//! Fillets and chamfers on straight edges between planar faces, fillets on straight edges
//! beside a cylinder that runs along them, and blends on whole circular edges between
//! faces round about the circle's axis (planes square to it, cylinders and cones on it).
//!
//! A blend is made with an exact boolean: a tool whose cross-section is the material
//! between the edge and the fillet arc (or chamfer line) is cut away from a convex edge,
//! or added to a concave one. Along a straight edge the tool is a prism, extended past
//! an edge end only where nothing lies beyond it, so it never bites into neighbouring
//! geometry. Round a circular edge it is the cross-section revolved about the axis (a
//! torus or cone face for the round or bevel); its straight sides are pushed off the
//! faces (out of the part at a convex edge, into it at a concave one) so that they cross
//! them rather than lie on them.
//!
//! Edges that run smoothly one into the next are blended together ([`blend_chain`]): each
//! edge's tool stops where its edge runs on, and the tools are united first.
//!
//! The behaviour is specified in `docs/re/shell-and-fillet.md` and
//! `docs/re/fillet-curved-edges.md`.

use crate::boolean::{self, BoolOp};
use crate::geom::{Curve, Frame, Surface};
use crate::profile::{Loop2, Segment, build_regions};
use crate::topo::{EdgeId, Solid};
use crate::{KernelError, Result, extrude};
use glam::{DVec2, DVec3};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Blend {
    /// Round with this radius.
    Fillet(f64),
    /// Equal-distance bevel, set back this far along each face.
    Chamfer(f64),
    /// Bevel set back `distance` along face `along` (an index into the solid's faces)
    /// and leaving that face at `angle` radians.
    ChamferAngle { distance: f64, angle: f64, along: usize },
    /// Bevel set back `distance` along face `along` and `other` along the edge's other
    /// face, each measured as a straight line from the edge in the plane square to it (on
    /// a curved face, the chord, as an equal-distance chamfer's is).
    ChamferDistances { distance: f64, other: f64, along: usize },
    /// Offset face bevel: the two faces offset `distance` into the part (out of it at a
    /// concave edge) meet where the bevel's ends are dropped back square to each face, as
    /// a fillet of that radius would touch them.
    ChamferOffset(f64),
    /// Round with this radius whose cross-section is not a circular arc: it touches the
    /// faces where a ball of the radius would, with the given profile between.
    Profiled { radius: f64, profile: Profile },
}

/// The cross-section of a fillet's round between where a ball of its radius touches the
/// two faces, when it is not the ball's circular arc (see `docs/re/fillet-curved-edges.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Profile {
    /// A conic tangent to both faces, weighted by rho: the shoulder point (the conic's
    /// middle) lies this fraction of the way from the middle of the chord between the
    /// contacts to the corner where the tangents meet. From 0.5 (a parabola) to 0.95 (a
    /// hyperbola close to the corner).
    ConicRho(f64),
    /// A conic tangent to both faces whose radius of curvature at the shoulder point is
    /// this.
    ConicRadius(f64),
    /// A curve tangent to both faces with the faces' own curvature where it meets them,
    /// so there is no jump in curvature across the boundary.
    CurvatureContinuous,
}

impl Profile {
    /// The rho values a conic fillet may have.
    pub const RHO: std::ops::RangeInclusive<f64> = 0.5..=0.95;

    /// Checks the profile's own value.
    pub fn check(&self) -> Result<()> {
        match *self {
            Profile::ConicRho(rho) if !Self::RHO.contains(&rho) => {
                invalid("a conic fillet's rho must be from 0.5 to 0.95")
            }
            Profile::ConicRadius(r) if !(r.is_finite() && r > 0.0) => {
                invalid("a conic fillet's radius must be a positive number")
            }
            _ => Ok(()),
        }
    }
}

impl Blend {
    /// The size the user gave: radius or distance.
    fn size(&self) -> f64 {
        match *self {
            Blend::Fillet(r) | Blend::Chamfer(r) | Blend::ChamferOffset(r) => r,
            Blend::ChamferAngle { distance, .. } | Blend::ChamferDistances { distance, .. } => distance,
            Blend::Profiled { radius, .. } => radius,
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        if matches!(self, Blend::Fillet(_) | Blend::Profiled { .. }) { "fillet" } else { "chamfer" }
    }

    /// How far the blend sets back along faces `fa` and `fb` where they meet at the angle
    /// `phi` (on the corner's side), as on flat faces.
    fn setbacks(&self, phi: f64, fa: usize, fb: usize) -> Result<(f64, f64)> {
        Ok(match *self {
            Blend::Fillet(r) | Blend::ChamferOffset(r) | Blend::Profiled { radius: r, .. } => {
                (r / (phi / 2.0).tan(), r / (phi / 2.0).tan())
            }
            Blend::Chamfer(c) => (c, c),
            Blend::ChamferDistances { distance, other, along } => {
                if !(other.is_finite() && other > 0.0) {
                    return invalid("the chamfer's second distance must be a positive number");
                }
                if along == fa {
                    (distance, other)
                } else if along == fb {
                    (other, distance)
                } else {
                    return invalid("the face the chamfer's distance is measured along is not at this edge");
                }
            }
            Blend::ChamferAngle { distance, angle, along } => {
                if !(angle > 0.0 && angle + phi < PI) {
                    return invalid(
                        "the chamfer's angle must be more than 0 and leave the corner's other face",
                    );
                }
                // The triangle of the edge and the bevel's ends: angle phi at the edge,
                // `angle` at the end on face `along` (law of sines).
                let other = distance * angle.sin() / (phi + angle).sin();
                if along == fa {
                    (distance, other)
                } else if along == fb {
                    (other, distance)
                } else {
                    return invalid("the face the chamfer's distance is measured along is not at this edge");
                }
            }
        })
    }
}

fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(KernelError::InvalidInput(msg.into()))
}

/// Refuses a blend wider than the faces next to `edge`. Each of `sides` is a face, the
/// direction from `p` on the edge into it, square to the edge, and how far the blend sets
/// back along it; where it ends must lie on the face, or on a face it runs on into
/// smoothly (see [`on_smooth_face`]). A refusal says how large a blend of the same kind
/// fits: the setbacks grow in proportion to the size, so it is the size scaled by the
/// shortest reach across a face over the setback that does not fit. (A
/// chamfer's second distance does not grow with its first, so where only that one does
/// not fit, no limit is given.)
fn check_fit(
    solid: &Solid,
    edge: EdgeId,
    blend: Blend,
    p: DVec3,
    sides: &[(usize, DVec3, f64)],
) -> Result<()> {
    let mut limit = Some(f64::INFINITY);
    let mut fits = true;
    for &(f, w, s) in sides {
        if on_smooth_face(solid, f, p + w * s * 0.999) {
            continue;
        }
        fits = false;
        let scales = !matches!(blend, Blend::ChamferDistances { along, .. } if along != f);
        limit = match (limit, scales) {
            (Some(l), true) => Some(l.min(blend.size() * reach(solid, f, p, w, s) / s)),
            _ => None,
        };
    }
    if fits {
        return Ok(());
    }
    Err(KernelError::BlendTooLarge { edge, blend: blend.name(), size: blend.size(), limit })
}

/// Whether `p` lies on face `f` or on a face that runs on smoothly from it: one reached
/// across edges where the faces on either side meet without a crease. A boolean can leave
/// one flat or curved face split into pieces along seams (the bottom of a plate united
/// with a lug, issue #216), and a blend's contact may cross such a seam onto the next
/// piece. [`boolean::face_contains`] still requires `p` to lie on that piece's surface,
/// so a contact that runs off onto a face of another shape, which the ball would not
/// touch where it was solved, is not counted.
pub(crate) fn on_smooth_face(solid: &Solid, f: usize, p: DVec3) -> bool {
    let mut seen = vec![f];
    let mut next = 0;
    while let Some(&g) = seen.get(next) {
        next += 1;
        if boolean::face_contains(solid, g, p) {
            return true;
        }
        let Some(face) = solid.faces.get(g) else {
            continue;
        };
        for c in face.loops().flat_map(|l| l.coedges.iter()) {
            let Some(e) = solid.edge(c.edge) else {
                continue;
            };
            let mid = e.curve.eval(0.5 * (e.t0 + e.t1));
            for h in solid.edge_faces(c.edge) {
                let h = h.0 as usize;
                if !seen.contains(&h) && smooth_at(solid, g, h, mid) {
                    seen.push(h);
                }
            }
        }
    }
    false
}

/// Whether faces `a` and `b` have the same outward normal at `p`, a point on an edge
/// they share.
fn smooth_at(solid: &Solid, a: usize, b: usize, p: DVec3) -> bool {
    let normal = |f: &crate::topo::Face| {
        let n = f.surface.normal_at(p);
        if f.reversed { -n } else { n }
    };
    match (solid.faces.get(a), solid.faces.get(b)) {
        (Some(fa), Some(fb)) => normal(fa).dot(normal(fb)) > 1.0 - 1e-9,
        _ => false,
    }
}

/// How far from `p`, on the boundary of face `f`, the face reaches in direction `w`,
/// given that it ends before `beyond`: the last point on it, found by bisection, so to
/// within the tolerance [`boolean::face_contains`] allows at a face's boundary.
fn reach(solid: &Solid, f: usize, p: DVec3, w: DVec3, beyond: f64) -> f64 {
    let (mut on, mut off) = (0.0, beyond);
    for _ in 0..60 {
        let t = 0.5 * (on + off);
        if on_smooth_face(solid, f, p + w * t) {
            on = t;
        } else {
            off = t;
        }
    }
    on
}

/// Blends one edge. New faces are tagged with `owner`, and the tool's three side
/// faces get the tags `tag_base`, `tag_base + 2` (the round or bevel face) and
/// `tag_base + 4`, so callers can give blend faces stable names.
pub fn blend_edge(
    solid: &Solid,
    edge: EdgeId,
    blend: Blend,
    owner: u32,
    tag_base: u32,
) -> Result<Vec<Solid>> {
    blend_chain(solid, &[(edge, tag_base)], blend, owner)
}

/// Blends edges that run smoothly one into the next (the top edges of an extruded slot,
/// say) in one step: each edge's tool is made against the solid as it is, stopping
/// exactly where its edge runs on into the next, and the tools are united and applied
/// once. Blending them one at a time instead would lose the joins: once an edge is
/// blended, its neighbour no longer runs on into anything. Each edge comes with its
/// tag base (see [`blend_edge`]).
pub fn blend_chain(solid: &Solid, edges: &[(EdgeId, u32)], blend: Blend, owner: u32) -> Result<Vec<Solid>> {
    // Closed-form tools where every edge has one; otherwise (a fillet with an edge between
    // faces not round about a common axis), or where joining and applying them meets
    // geometry the exact booleans do not yet handle, one swept tool along the whole run.
    match analytic_chain(solid, edges, blend, owner) {
        Err(KernelError::Unsupported(_)) => {
            let ids: Vec<EdgeId> = edges.iter().map(|e| e.0).collect();
            let tag_base = edges.first().map_or(0, |e| e.1);
            let (mut tool, convex, contacts) =
                crate::rolling::rolling_run_tool(solid, &ids, blend, tag_base)?;
            tool.set_owner(owner);
            let op = if convex { BoolOp::Subtract } else { BoolOp::Union };
            boolean::boolean_with_contacts(solid, &tool, op, &contacts)
        }
        other => other,
    }
}

/// Blends a run of edges with a size that varies along it, as `law` sets it: a variable
/// fillet or chamfer (`docs/re/variable-size-blends.md`). `blend` gives the kind of blend
/// (its own size is replaced by the law's). The edges must run smoothly one into the next.
pub fn blend_chain_varying(
    solid: &Solid,
    edges: &[(EdgeId, u32)],
    blend: Blend,
    law: &crate::size_law::SizeLaw,
    owner: u32,
) -> Result<Vec<Solid>> {
    let ids: Vec<EdgeId> = edges.iter().map(|e| e.0).collect();
    let tag_base = edges.first().map_or(0, |e| e.1);
    let (mut tool, convex, contacts) =
        crate::rolling::rolling_run_tool_varying(solid, &ids, blend, Some(law), tag_base)?;
    tool.set_owner(owner);
    let op = if convex { BoolOp::Subtract } else { BoolOp::Union };
    boolean::boolean_with_contacts(solid, &tool, op, &contacts)
}

/// [`blend_chain`] with closed-form tools, united and applied.
fn analytic_chain(solid: &Solid, edges: &[(EdgeId, u32)], blend: Blend, owner: u32) -> Result<Vec<Solid>> {
    let mut acc: Option<(Solid, bool)> = None;
    for &(edge, tag_base) in edges {
        let (t, convex) = analytic_tool(solid, edge, blend, tag_base)?;
        acc = Some(match acc {
            None => (t, convex),
            Some((a, c)) => {
                if c != convex {
                    return Err(KernelError::Unsupported(
                        "blending a smooth run of edges that are convex in part and concave in part".into(),
                    ));
                }
                let mut joined = boolean::boolean(&a, &t, BoolOp::Union)?;
                if joined.len() != 1 {
                    return invalid("the blends along these edges do not join up");
                }
                (joined.remove(0), c)
            }
        });
    }
    let (mut tool, convex) = acc.ok_or_else(|| KernelError::InvalidInput("no edge to blend".into()))?;
    tool.set_owner(owner);
    let op = if convex { BoolOp::Subtract } else { BoolOp::Union };
    boolean::boolean(solid, &tool, op)
}

/// Every edge among `candidates` joined to `edge` through smooth runs, `edge` first.
pub fn smooth_run(solid: &Solid, edge: EdgeId, candidates: &[EdgeId]) -> Vec<EdgeId> {
    let mut run = vec![edge];
    let mut k = 0;
    while k < run.len() {
        let e = run[k];
        for &c in candidates {
            if !run.contains(&c) && joined_smoothly(solid, e, c) {
                run.push(c);
            }
        }
        k += 1;
    }
    run
}

/// How an edge bends: `Some(true)` where its two faces meet in a convex crease, `Some(false)`
/// in a concave one, `None` where it is no crease (its faces are tangent there, or it is
/// not shared by two faces, as a seam is not).
pub fn crease(solid: &Solid, edge: EdgeId) -> Option<bool> {
    let e = solid.edge(edge)?;
    let tm = 0.5 * (e.t0 + e.t1);
    let h = (e.t1 - e.t0) * 1e-6;
    let p = e.curve.eval(tm);
    let d = (e.curve.eval(tm + h) - e.curve.eval(tm - h)).normalize_or_zero();
    let sides = edge_sides(solid, edge, p, d);
    let [(fa, _, wa), (fb, nb, _)] = sides[..] else { return None };
    if fa == fb {
        return None;
    }
    let bend = wa.dot(nb);
    (bend.abs() > 1e-6).then_some(bend < 0.0)
}

/// The edges to blend when tangent propagation is on: `seeds` and every crease that runs
/// smoothly on from them, edge to edge, bending the same way as the edge it runs on from
/// (see `docs/re/tangent-propagation.md`). In the order found, seeds first.
pub fn tangent_edges(solid: &Solid, seeds: &[EdgeId]) -> Vec<EdgeId> {
    let creases: Vec<(EdgeId, bool)> = (0..solid.edges.len())
        .map(|i| EdgeId(i as u32))
        .filter_map(|e| crease(solid, e).map(|c| (e, c)))
        .collect();
    let mut out: Vec<EdgeId> = seeds.to_vec();
    let mut k = 0;
    while k < out.len() {
        let e = out[k];
        if let Some(convex) = crease(solid, e) {
            for &(c, cc) in &creases {
                if cc == convex && !out.contains(&c) && joined_smoothly(solid, e, c) {
                    out.push(c);
                }
            }
        }
        k += 1;
    }
    out
}

/// Whether edges `a` and `b` share an end where one runs smoothly on into the other.
fn joined_smoothly(solid: &Solid, a: EdgeId, b: EdgeId) -> bool {
    let (Some(ea), Some(eb)) = (solid.edge(a), solid.edge(b)) else { return false };
    let leaving = |e: &crate::topo::Edge, t: f64, toward: f64| {
        let h = (toward - t) * 1e-6;
        (e.curve.eval(t + h) - e.curve.eval(t)).normalize_or_zero()
    };
    let ends = |e: &crate::topo::Edge| [(e.start, leaving(e, e.t0, e.t1)), (e.end, leaving(e, e.t1, e.t0))];
    ends(ea).iter().any(|(va, da)| ends(eb).iter().any(|(vb, db)| va == vb && da.dot(*db) < -1.0 + 1e-6))
}

/// The tool for a blend in closed form: a prism along a straight edge, the corner
/// revolved round a circular one.
fn analytic_tool(solid: &Solid, edge: EdgeId, blend: Blend, tag_base: u32) -> Result<(Solid, bool)> {
    let size = blend.size();
    if !(size.is_finite() && size > 0.0) {
        return invalid("the size must be a positive number");
    }
    if let Blend::Profiled { profile, .. } = blend {
        // Only a circular round has a closed form; the others are swept.
        profile.check()?;
        return Err(KernelError::Unsupported("fillet profiles other than circular arcs".into()));
    }
    let e = solid.edge(edge).ok_or_else(|| KernelError::InvalidInput("the edge does not exist".into()))?;
    if let Curve::Circle { frame, radius } = e.curve {
        return round_edge_tool(solid, edge, &frame, radius, blend, tag_base);
    }
    let Curve::Line { .. } = e.curve else {
        return Err(KernelError::Unsupported(
            "fillets and chamfers on curved edges other than circles".into(),
        ));
    };
    let p0 = e.curve.eval(e.t0);
    let p1 = e.curve.eval(e.t1);
    let len = (p1 - p0).length();
    let d = (p1 - p0) / len;

    // The two faces meeting at the edge, with the direction pointing from the edge into
    // each face. A cylinder along the edge (a boss's side meeting a face parallel to its
    // axis) has the same normal all along it, so it is taken here too; a round is then a
    // cylinder as well (see [`ruled_round_tool`]).
    let mut sides: Vec<(usize, DVec3, DVec3)> = Vec::new();
    let mut curved = false;
    for (fi, face) in solid.faces.iter().enumerate() {
        for l in face.loops() {
            for c in &l.coedges {
                if c.edge != edge {
                    continue;
                }
                let n = match face.surface {
                    Surface::Plane { frame } => {
                        if face.reversed {
                            -frame.z
                        } else {
                            frame.z
                        }
                    }
                    Surface::Cylinder { frame, .. } if frame.z.cross(d).length() < 1e-9 => {
                        curved = true;
                        face.normal_at(p0)
                    }
                    _ => {
                        return Err(KernelError::Unsupported(
                            "fillets and chamfers next to curved faces".into(),
                        ));
                    }
                };
                let travel = if c.reversed { -d } else { d };
                // Loops run counter-clockwise about the outward normal, so
                // the face lies to the left of its edges.
                sides.push((fi, n, n.cross(travel).normalize()));
            }
        }
    }
    let [(fa, na, wa), (fb, nb, wb)] = sides[..] else {
        return invalid("the edge is not shared by exactly two faces");
    };
    let bend = wa.dot(nb);
    if bend.abs() < 1e-9 {
        return invalid("the faces at this edge are tangent; there is nothing to blend");
    }
    let convex = bend < 0.0;
    if curved {
        return ruled_round_tool(
            solid,
            edge,
            blend,
            tag_base,
            [p0, p1],
            [(fa, na, wa), (fb, nb, wb)],
            convex,
        );
    }
    let phi = wa.dot(wb).clamp(-1.0, 1.0).acos();
    let (sa, sb) = blend.setbacks(phi, fa, fb)?;
    let setback = sa.max(sb);

    // The blend must fit on both faces.
    let mid = (p0 + p1) * 0.5;
    check_fit(solid, edge, blend, mid, &[(fa, wa, sa), (fb, wb, sb)])?;

    // Cross-section in a frame with z along the edge and x into face A.
    let frame = Frame::new(p0, d, wa)?;
    let to2 = |v: DVec3| DVec2::new(v.dot(frame.x), v.dot(frame.y));
    let a = to2(wa * sa);
    let b = to2(wb * sb);
    let round = match blend {
        Blend::Fillet(r) => {
            let center = to2((wa + wb).normalize() * (r / (phi / 2.0).sin()));
            [true, false]
                .into_iter()
                .filter_map(|ccw| Segment::arc_from_center(center, a, b, ccw))
                .find(|s| matches!(s, Segment::Arc { sweep, .. } if sweep.abs() < PI))
                .ok_or_else(|| KernelError::InvalidInput("degenerate fillet".into()))?
        }
        _ => Segment::Line { a, b },
    };
    let along_edge = [p0, mid, p1];
    let push = fit_push(solid, a, b, DVec2::ZERO, to2(na), to2(nb), setback, convex, |q| {
        along_edge.map(|p| p + frame.x * q.x + frame.y * q.y)
    })?;
    let regions =
        build_regions(&[pushed_section(round, a, b, DVec2::ZERO, to2(na), to2(nb), push, tag_base)])?;

    // Extend past an end only where the far side is open (convex) or solid
    // (concave), so the extension changes nothing but avoids slivers.
    let margin = setback * 2.0;
    let probe = (wa + wb) * setback * 0.25;
    let extend = |end: DVec3, out: DVec3| -> Result<f64> {
        // Where the edge runs smoothly on into another, that edge's blend carries on
        // from here, so this one stops exactly at the end.
        if runs_on(solid, edge, end, out) {
            return Ok(0.0);
        }
        let inside = boolean::contains_point(solid, end + out * (margin * 0.5) + probe)?;
        Ok(if inside != convex { margin } else { 0.0 })
    };
    let z0 = -extend(p0, -d)?;
    let z1 = len + extend(p1, d)?;
    let region = regions.first().ok_or_else(|| KernelError::InvalidInput("degenerate blend".into()))?;
    let tool = extrude::extrude(&frame, region, z0, z1)?;
    Ok((tool, convex))
}

/// Rounds a straight edge where one of its faces or both are cylinders along it (the side
/// of a boss meeting a face parallel to its axis), with the side being rounded inside each
/// cylinder. In the section across the edge each face is a line or a circle, and the round
/// is the circle of the radius tangent to both: its centre lies on each face moved in by
/// the radius (a line, or a circle `r` smaller about the same centre). The tool is that
/// section, closed by sides pushed off the faces at the round's ends, extruded along the
/// edge as for flat faces; its round face is a cylinder. A chamfer next to a curved face,
/// and a round on the outside of a cylinder (a hole's side at a convex edge), are left to
/// the swept tool.
#[allow(clippy::too_many_arguments)]
fn ruled_round_tool(
    solid: &Solid,
    edge: EdgeId,
    blend: Blend,
    tag_base: u32,
    [p0, p1]: [DVec3; 2],
    sides: [(usize, DVec3, DVec3); 2],
    convex: bool,
) -> Result<(Solid, bool)> {
    let Blend::Fillet(r) = blend else {
        return Err(KernelError::Unsupported("chamfers next to curved faces".into()));
    };
    let len = (p1 - p0).length();
    let d = (p1 - p0) / len;
    let mid = (p0 + p1) * 0.5;
    let [(_, _, wa), (_, _, wb)] = sides;
    let frame = Frame::new(p0, d, wa)?;
    let to2 = |v: DVec3| DVec2::new(v.dot(frame.x), v.dot(frame.y));
    let k = if convex { 1.0 } else { -1.0 };
    // Each face in the section: a line through the edge (the origin) with outward normal
    // `n`, or a circle about `o` of radius `big` whose outward normal is `e` times the
    // direction away from `o`.
    enum Side {
        Line { n: DVec2 },
        Circle { o: DVec2, big: f64, e: f64 },
    }
    let mut section = Vec::new();
    for (f, n, _) in sides {
        section.push(match solid.faces[f].surface {
            Surface::Cylinder { frame: cf, radius: big } => {
                let o = to2(cf.origin - p0);
                let e = if to2(n).dot(-o) >= 0.0 { 1.0 } else { -1.0 };
                // The side being rounded (the material at a convex edge, the empty side at a
                // concave one) must lie inside the cylinder.
                if k * e < 0.0 {
                    return Err(KernelError::Unsupported(
                        "rounding an edge on the outside of a cylinder".into(),
                    ));
                }
                if big <= r * (1.0 + 1e-9) {
                    return Err(KernelError::BlendTooLarge {
                        edge,
                        blend: blend.name(),
                        size: r,
                        limit: Some(big),
                    });
                }
                Side::Circle { o, big, e }
            }
            _ => Side::Line { n: to2(n) },
        });
    }
    // How far `q` lies outside a face moved in by the radius, and the direction that grows
    // it fastest.
    let offset = |s: &Side, q: DVec2| match *s {
        Side::Line { n } => (q.dot(n) + k * r, n),
        Side::Circle { o, big, .. } => ((q - o).length() - (big - r), (q - o).normalize_or_zero()),
    };
    // The round's centre, by Newton's method from where the faces' tangent lines at the
    // edge, moved in, meet.
    let [na0, nb0] = [to2(sides[0].1), to2(sides[1].1)];
    let solve = |n1: DVec2, n2: DVec2, t1: f64, t2: f64| {
        let det = n1.perp_dot(n2);
        (det.abs() > 1e-12).then(|| DVec2::new(t1 * n2.y - t2 * n1.y, n1.x * t2 - n2.x * t1) / det)
    };
    let mut q = solve(na0, nb0, -k * r, -k * r)
        .ok_or_else(|| KernelError::InvalidInput("degenerate fillet".into()))?;
    for _ in 0..64 {
        let (fa_, ga) = offset(&section[0], q);
        let (fb_, gb) = offset(&section[1], q);
        let Some(step) = solve(ga, gb, -fa_, -fb_) else { break };
        q += step;
        if step.length() < 1e-15 * (1.0 + q.length()) {
            break;
        }
    }
    let tol = 1e-9 * (1.0 + r + q.length());
    if section.iter().any(|s| offset(s, q).0.abs() > tol) {
        return invalid("the faces next to this edge leave no room for a fillet of this size");
    }
    // Where the round touches each face, and the face's outward normal there.
    let touch = |s: &Side| match *s {
        Side::Line { n } => (q + n * (k * r), n),
        Side::Circle { o, big, e } => {
            let u = (q - o).normalize_or_zero();
            (o + u * big, u * e)
        }
    };
    let ((a, na), (b, nb)) = (touch(&section[0]), touch(&section[1]));
    let world = |v: DVec2, at: DVec3| at + frame.x * v.x + frame.y * v.y;
    // The round must fit on both faces, as for flat faces; a cylinder's contact is checked
    // just short of the round's end, on the cylinder.
    let mut flat = Vec::new();
    for (s, (f, _, w), end) in [(&section[0], sides[0], a), (&section[1], sides[1], b)] {
        match *s {
            Side::Line { .. } => flat.push((f, w, end.length())),
            Side::Circle { o, big, .. } => {
                let (from, to) = (-o, end - o);
                let turn = from.perp_dot(to).atan2(from.dot(to)) * 0.999;
                let p = o + DVec2::from_angle(turn).rotate(from).normalize_or_zero() * big;
                if !on_smooth_face(solid, f, world(p, mid)) {
                    return Err(KernelError::BlendTooLarge {
                        edge,
                        blend: blend.name(),
                        size: r,
                        limit: None,
                    });
                }
            }
        }
    }
    check_fit(solid, edge, blend, mid, &flat)?;
    let round = [true, false]
        .into_iter()
        .filter_map(|ccw| Segment::arc_from_center(q, a, b, ccw))
        .find(|s| matches!(s, Segment::Arc { sweep, .. } if sweep.abs() < PI))
        .ok_or_else(|| KernelError::InvalidInput("degenerate fillet".into()))?;
    let setback = a.length().max(b.length());
    let push = fit_push(solid, a, b, DVec2::ZERO, na, nb, setback, convex, |v| {
        [p0, mid, p1].map(|at| world(v, at))
    })?;
    let regions = build_regions(&[pushed_section(round, a, b, DVec2::ZERO, na, nb, push, tag_base)])?;
    // Past an end only where the far side is open (convex) or solid (concave), as for flat
    // faces.
    let margin = setback * 2.0;
    let probe = (wa + wb) * setback * 0.25;
    let extend = |end: DVec3, out: DVec3| -> Result<f64> {
        if runs_on(solid, edge, end, out) {
            return Ok(0.0);
        }
        let inside = boolean::contains_point(solid, end + out * (margin * 0.5) + probe)?;
        Ok(if inside != convex { margin } else { 0.0 })
    };
    let z0 = -extend(p0, -d)?;
    let z1 = len + extend(p1, d)?;
    let region = regions.first().ok_or_else(|| KernelError::InvalidInput("degenerate blend".into()))?;
    Ok((extrude::extrude(&frame, region, z0, z1)?, convex))
}

/// The faces at an edge, each with its outward normal at `p` and the direction from
/// the edge into it there (`tangent` is the edge's direction at `p`).
pub(crate) fn edge_sides(
    solid: &Solid,
    edge: EdgeId,
    p: DVec3,
    tangent: DVec3,
) -> Vec<(usize, DVec3, DVec3)> {
    let mut sides = Vec::new();
    for (fi, face) in solid.faces.iter().enumerate() {
        for c in face.loops().flat_map(|l| &l.coedges) {
            if c.edge != edge {
                continue;
            }
            let n = face.normal_at(p);
            let travel = if c.reversed { -tangent } else { tangent };
            // Loops run counter-clockwise about the outward normal, so the face lies to
            // the left of its edges.
            sides.push((fi, n, n.cross(travel).normalize_or_zero()));
        }
    }
    sides
}

/// Whether `s` is a plane square to the axis through `o` along `a`, or a cylinder or
/// cone on that axis: a surface whose meridian is a straight line.
fn coaxial_line_surface(s: &Surface, o: DVec3, a: DVec3) -> bool {
    let on_axis = |f: &Frame| {
        let d = f.origin - o;
        f.z.cross(a).length() < 1e-9 && (d - a * d.dot(a)).length() < 1e-9 * (1.0 + d.length())
    };
    match s {
        Surface::Plane { frame } => frame.z.cross(a).length() < 1e-9,
        Surface::Cylinder { frame, .. } | Surface::Cone { frame, .. } => on_axis(frame),
        _ => false,
    }
}

/// A blend tool's cross-section: the `round` (or bevel) from `pa` on face A to `pb` on
/// face B, closed by sides pushed off the faces (whose outward normals in the section
/// are `na` and `nb`, meeting at the edge `c`): out of the part at a convex edge, where
/// the tool cuts, into it at a concave one, where the tool adds. Lying on the faces
/// instead, the tool's sides would coincide with them, and where tools meet a curved
/// round could touch a flat side at a point; pushed off, every side crosses the faces.
/// `push` is how far, out of the part where positive (see [`fit_push`]).
#[allow(clippy::too_many_arguments)]
fn pushed_section(
    round: Segment,
    pa: DVec2,
    pb: DVec2,
    c: DVec2,
    na: DVec2,
    nb: DVec2,
    push: f64,
    tag_base: u32,
) -> Loop2 {
    let [pa2, pc2, pb2] = pushed_corners(pa, pb, c, na, nb, push);
    let segs = vec![
        round,
        Segment::Line { a: pb, b: pb2 },
        Segment::Line { a: pb2, b: pc2 },
        Segment::Line { a: pc2, b: pa2 },
        Segment::Line { a: pa2, b: pa },
    ];
    Loop2::with_tags(segs, vec![tag_base + 2, tag_base + 4, tag_base + 4, tag_base, tag_base])
}

/// The corners of a tool's section pushed `push` off the faces: beside `pa`, beside the
/// edge `c`, and beside `pb`.
fn pushed_corners(pa: DVec2, pb: DVec2, c: DVec2, na: DVec2, nb: DVec2, push: f64) -> [DVec2; 3] {
    [pa + na * push, c + (na + nb) * push, pb + nb * push]
}

/// How far to push a tool's sides off the faces (see [`pushed_section`]), signed as
/// `pushed_section` takes it: half the setback, or less where that would carry the
/// pushed part of the tool through the part (at a concave edge, out through the far side
/// of a face thinner than that) or into other parts of it (at a convex edge). The tool is
/// added to the part at a concave edge and cut from it at a convex one, so its pushed
/// part must lie in the part, or out of it, for the blend to change nothing but the edge.
/// `world` places a point of the section at a few places along the edge; the pushed
/// corners and the middles of the pushed sides are checked there. A blend that leaves no
/// room for any push is refused.
#[allow(clippy::too_many_arguments)]
fn fit_push<const N: usize>(
    solid: &Solid,
    pa: DVec2,
    pb: DVec2,
    c: DVec2,
    na: DVec2,
    nb: DVec2,
    setback: f64,
    convex: bool,
    world: impl Fn(DVec2) -> [DVec3; N],
) -> Result<f64> {
    let sign = if convex { 1.0 } else { -1.0 };
    let mut push = setback * 0.5;
    for _ in 0..6 {
        let [pa2, pc2, pb2] = pushed_corners(pa, pb, c, na, nb, sign * push);
        let section =
            [pa2, pc2, pb2, (pa + pa2) * 0.5, (pa2 + pc2) * 0.5, (pc2 + pb2) * 0.5, (pb2 + pb) * 0.5];
        let points: Vec<DVec3> = section.iter().flat_map(|q| world(*q)).collect();
        let fits =
            boolean::locate_points(solid, &points)?.iter().all(|l| l.is_none_or(|inside| inside != convex));
        if fits {
            return Ok(sign * push);
        }
        push *= 0.5;
    }
    invalid(if convex {
        "the blend would cut into other parts of the solid next to this edge"
    } else {
        "the faces next to this edge are too thin for a blend of this size"
    })
}

/// Whether another edge leaves the vertex at `end` (an end of `edge`) in the direction
/// `out` that `edge` would carry on in: the edges join smoothly there.
pub(crate) fn runs_on(solid: &Solid, edge: EdgeId, end: DVec3, out: DVec3) -> bool {
    solid.edges.iter().enumerate().any(|(i, e)| {
        if i == edge.index() {
            return false;
        }
        let leaving = |t: f64, toward: f64| {
            let h = (toward - t) * 1e-6;
            (e.curve.eval(t + h) - e.curve.eval(t)).normalize_or_zero()
        };
        let starts =
            solid.vertex(e.start).is_some_and(|v| (v.point - end).length() < 1e-9 * (1.0 + end.length()));
        let ends =
            solid.vertex(e.end).is_some_and(|v| (v.point - end).length() < 1e-9 * (1.0 + end.length()));
        (starts && leaving(e.t0, e.t1).dot(out) > 1.0 - 1e-6)
            || (ends && leaving(e.t1, e.t0).dot(out) > 1.0 - 1e-6)
    })
}

/// Blends a circular edge, whole or an arc (see the module notes).
fn round_edge_tool(
    solid: &Solid,
    edge: EdgeId,
    circle: &Frame,
    radius: f64,
    blend: Blend,
    tag_base: u32,
) -> Result<(Solid, bool)> {
    let e = solid.edge(edge).ok_or_else(|| KernelError::InvalidInput("the edge does not exist".into()))?;
    let (o, a) = (circle.origin, circle.z);
    let dir = (e.t1 - e.t0).signum();
    let sweep = (e.t1 - e.t0).abs();
    let whole = (sweep - 2.0 * PI).abs() <= 1e-9;
    // Position and direction of travel round the circle at parameter `t`.
    let at = |t: f64| o + (circle.x * t.cos() + circle.y * t.sin()) * radius;
    let along = |t: f64| (circle.y * t.cos() - circle.x * t.sin()) * dir;
    let mid = 0.5 * (e.t0 + e.t1);
    let p = at(mid);
    let sides = edge_sides(solid, edge, p, along(mid));
    let [(fa, na, wa), (fb, nb, wb)] = sides[..] else {
        return invalid("the edge is not shared by exactly two faces");
    };
    for f in [fa, fb] {
        if !coaxial_line_surface(&solid.faces[f].surface, o, a) {
            return Err(KernelError::Unsupported(
                "fillets and chamfers on circular edges next to faces not round about the same axis".into(),
            ));
        }
    }
    let size = blend.size();
    let bend = wa.dot(nb);
    if bend.abs() < 1e-9 {
        return invalid("the faces at this edge are tangent; there is nothing to blend");
    }
    let convex = bend < 0.0;
    let phi = wa.dot(wb).clamp(-1.0, 1.0).acos();
    let (sa, sb) = blend.setbacks(phi, fa, fb)?;
    let setback = sa.max(sb);
    check_fit(solid, edge, blend, p, &[(fa, wa, sa), (fb, wb, sb)])?;

    // The cross-section in the meridian half-plane through `p`: x away from the axis,
    // y along it, the edge at (radius, 0).
    let radial = (p - o).normalize();
    let to2 = |v: DVec3| DVec2::new(v.dot(radial), v.dot(a));
    let c = DVec2::new(radius, 0.0);
    let (wa2, wb2, na2, nb2) = (to2(wa), to2(wb), to2(na), to2(nb));
    let pa = c + wa2 * sa;
    let pb = c + wb2 * sb;
    // Wider than the circle: the cross-section reaches the axis. The setbacks grow with
    // the size, so the largest that fits takes the nearer contact just to the axis.
    let too_big = || {
        let limit = [(wa2, sa), (wb2, sb)]
            .into_iter()
            .filter(|(w, _)| w.x < 0.0)
            .map(|(w, s)| size * radius / (-w.x * s))
            .fold(None, |m: Option<f64>, l| Some(m.map_or(l, |m| m.min(l))));
        Err(KernelError::BlendTooLarge { edge, blend: blend.name(), size, limit })
    };
    let round = match blend {
        Blend::Fillet(r) => {
            let center = c + (wa2 + wb2).normalize() * (r / (phi / 2.0).sin());
            [true, false]
                .into_iter()
                .filter_map(|ccw| Segment::arc_from_center(center, pa, pb, ccw))
                .find(|s| matches!(s, Segment::Arc { sweep, .. } if sweep.abs() < PI))
                .ok_or_else(|| KernelError::InvalidInput("degenerate fillet".into()))?
        }
        _ => Segment::Line { a: pa, b: pb },
    };
    let angles = if whole { [e.t0, e.t0 + 2.0 * PI / 3.0, e.t0 + 4.0 * PI / 3.0] } else { [e.t0, mid, e.t1] };
    let push = fit_push(solid, pa, pb, c, na2, nb2, setback, convex, |q| {
        angles.map(|t| o + (at(t) - o).normalize() * q.x + a * q.y)
    })?;
    let regions = build_regions(&[pushed_section(round, pa, pb, c, na2, nb2, push, tag_base)])?;
    let region = regions.first().ok_or_else(|| KernelError::InvalidInput("degenerate blend".into()))?;
    // How far round the tool turns: the whole circle, or the arc, carried on past an
    // end (by the same margin as a straight edge's) only where nothing lies beyond it,
    // and never where the edge runs smoothly on into the next.
    let (start, turn) = if whole {
        (e.t0, 2.0 * PI)
    } else {
        let margin = setback * 2.0;
        let extend = |t: f64, out: DVec3| -> Result<f64> {
            let end = at(t);
            if runs_on(solid, edge, end, out) {
                return Ok(0.0);
            }
            let ends = edge_sides(solid, edge, end, along(t));
            let [(_, _, ua), (_, _, ub)] = ends[..] else { return Ok(0.0) };
            let probe = end + out * (margin * 0.5) + (ua + ub) * setback * 0.25;
            let inside = boolean::contains_point(solid, probe)?;
            Ok(if inside != convex { margin / radius } else { 0.0 })
        };
        let before = extend(e.t0, -along(e.t0))?;
        let after = extend(e.t1, along(e.t1))?;
        let turn = (sweep + before + after).min(2.0 * PI - 1e-6);
        (e.t0 - dir * before, turn)
    };
    let x0 = (at(start) - o).normalize();
    let frame = Frame { origin: o, x: x0, y: a, z: x0.cross(a) };
    // A positive turn of the revolve goes towards frame.z, which is backwards along
    // the circle's parameter.
    // How close the cross-section comes to the axis: its arc bulges away from it, and its
    // sides are pushed off the faces, away from it too.
    let nearest = [pa, pb, c].into_iter().map(|q| q.x).fold(f64::MAX, f64::min);
    let tool = match crate::revolve::revolve(&frame, region, DVec2::ZERO, DVec2::Y, -dir * turn) {
        Ok(t) => t,
        // The round's circle reaching the axis though the cross-section does not (a
        // round about the end of an earlier, not much larger, round): its torus would cut
        // through itself, so the round is swept instead.
        Err(KernelError::InvalidInput(_) | KernelError::Unsupported(_)) if nearest > 1e-9 * radius => {
            return Err(KernelError::Unsupported("a round whose torus would cut through itself".into()));
        }
        // The cross-section reaching the axis: the blend is wider than the circle.
        Err(KernelError::InvalidInput(_) | KernelError::Unsupported(_)) => return too_big(),
        Err(err) => return Err(err),
    };
    Ok((tool, convex))
}

/// Finds the edge closest to `p` (within `tol`).
pub fn edge_near(solid: &Solid, p: DVec3, tol: f64) -> Option<EdgeId> {
    solid
        .edges
        .iter()
        .enumerate()
        .map(|(i, e)| (i, e.curve.distance_to(p, e.t0, e.t1)))
        .filter(|(_, d)| *d < tol)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| EdgeId(i as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{check, mass, tess};

    fn prism(pts: &[DVec2], h: f64) -> Solid {
        let l = Loop2::new(
            (0..pts.len()).map(|i| Segment::Line { a: pts[i], b: pts[(i + 1) % pts.len()] }).collect(),
        );
        let r = build_regions(&[l]).expect("region");
        extrude::extrude(&Frame::world(), &r[0], 0.0, h).expect("prism")
    }

    fn cube(s: f64) -> Solid {
        prism(&[DVec2::ZERO, DVec2::new(s, 0.0), DVec2::new(s, s), DVec2::new(0.0, s)], s)
    }

    fn volume(solids: &[Solid]) -> f64 {
        solids
            .iter()
            .map(|s| {
                check::validate(s).expect("valid");
                let m = tess::tessellate(s, &tess::TessParams::default()).expect("tess");
                assert!(m.is_watertight());
                mass::properties(&m).volume
            })
            .sum()
    }

    fn edge(s: &Solid, p: DVec3) -> EdgeId {
        edge_near(s, p, 1e-6).expect("edge")
    }

    #[test]
    fn concave_blend_consuming_both_faces() {
        // An L-section, (0,0) (10,0) (10,3) (3,3) (3,10) (0,10) in xz, 10 long in y. A
        // blend of 7 at its inside edge reaches the far edges of both faces beside it,
        // where the legs are only 3 thick: the tool must add the blend and nothing beyond.
        let section = [(0.0, 0.0), (10.0, 0.0), (10.0, 3.0), (3.0, 3.0), (3.0, 10.0), (0.0, 10.0)];
        let l = Loop2::new(
            (0..6)
                .map(|i| {
                    let (a, b) = (section[i], section[(i + 1) % 6]);
                    Segment::Line { a: DVec2::new(a.0, a.1), b: DVec2::new(b.0, b.1) }
                })
                .collect(),
        );
        let r = build_regions(&[l]).expect("region");
        let f = Frame { origin: DVec3::ZERO, x: DVec3::X, y: DVec3::Z, z: DVec3::NEG_Y };
        let block = extrude::extrude(&f, &r[0], -10.0, 0.0).expect("block");
        let inside = edge(&block, DVec3::new(3.0, 5.0, 3.0));
        let c = blend_edge(&block, inside, Blend::Chamfer(7.0), 1, 0).expect("chamfer");
        assert!((volume(&c) - (510.0 + 24.5 * 10.0)).abs() < 1e-9, "{}", volume(&c));
        let r = blend_edge(&block, inside, Blend::Fillet(7.0), 1, 0).expect("fillet");
        let want = 510.0 + (49.0 - 49.0 * PI / 4.0) * 10.0;
        let fine =
            tess::tessellate(&r[0], &tess::TessParams { chord: 1e-6, max_angle: 0.0005 }).expect("tess");
        let v = mass::properties(&fine).volume;
        assert!((v - want).abs() < 1e-3, "{v} vs {want}");
    }

    #[test]
    fn fillet_one_cube_edge() {
        let c = cube(10.0);
        let r =
            blend_edge(&c, edge(&c, DVec3::new(5.0, 0.0, 10.0)), Blend::Fillet(2.0), 7, 0).expect("fillet");
        assert_eq!(r.len(), 1);
        let exact = 1000.0 - (4.0 - PI) * 10.0;
        assert!((volume(&r) - exact).abs() < 0.05, "{}", volume(&r));
        // The round face belongs to the fillet.
        assert!(r[0].faces.iter().any(|f| f.owner == 7 && matches!(f.surface, Surface::Cylinder { .. })));
    }

    #[test]
    fn chamfer_one_cube_edge() {
        let c = cube(10.0);
        let r = blend_edge(&c, edge(&c, DVec3::new(10.0, 5.0, 10.0)), Blend::Chamfer(3.0), 1, 0)
            .expect("chamfer");
        assert!((volume(&r) - (1000.0 - 4.5 * 10.0)).abs() < 1e-6);
    }

    #[test]
    fn fillet_all_four_top_edges() {
        let mut s = cube(10.0);
        for mid in [
            DVec3::new(5.0, 0.0, 10.0),
            DVec3::new(10.0, 5.0, 10.0),
            DVec3::new(5.0, 10.0, 10.0),
            DVec3::new(0.0, 5.0, 10.0),
        ] {
            let e = edge(&s, mid);
            s = blend_edge(&s, e, Blend::Fillet(2.0), 1, 0).expect("fillet").remove(0);
        }
        // Four straight runs of fillet section plus four mitred corners.
        let v = volume(std::slice::from_ref(&s));
        let section = 4.0 - PI;
        assert!(v < 1000.0 - section * 4.0 * 6.0 && v > 1000.0 - section * 40.0, "{v}");
        assert_eq!(check::genus(&s).expect("genus"), 0);
    }

    #[test]
    fn chamfer_three_edges_at_a_corner() {
        let mut s = cube(10.0);
        for mid in [DVec3::new(5.0, 0.0, 10.0), DVec3::new(0.0, 5.0, 10.0), DVec3::new(0.0, 0.0, 5.0)] {
            let e = edge(&s, mid);
            s = blend_edge(&s, e, Blend::Chamfer(2.0), 1, 0).expect("chamfer").remove(0);
        }
        let v = volume(std::slice::from_ref(&s));
        assert!(v < 1000.0 - 3.0 * 2.0 * 6.0 && v > 1000.0 - 3.0 * 2.0 * 10.0, "{v}");
    }

    #[test]
    fn fillet_three_edges_at_a_corner() {
        let mut s = cube(10.0);
        for mid in [DVec3::new(5.0, 0.0, 10.0), DVec3::new(0.0, 5.0, 10.0), DVec3::new(0.0, 0.0, 5.0)] {
            let e = edge(&s, mid);
            s = blend_edge(&s, e, Blend::Fillet(2.0), 1, 0).expect("fillet").remove(0);
        }
        let v = volume(std::slice::from_ref(&s));
        let section = 4.0 - PI;
        assert!(v < 1000.0 - section * 3.0 * 6.0 && v > 1000.0 - section * 30.0, "{v}");
    }

    #[test]
    fn fillet_a_concave_edge_adds_material() {
        // L-shaped prism: the inside corner edge runs along z at (4, 4).
        let l = prism(
            &[
                DVec2::ZERO,
                DVec2::new(10.0, 0.0),
                DVec2::new(10.0, 4.0),
                DVec2::new(4.0, 4.0),
                DVec2::new(4.0, 10.0),
                DVec2::new(0.0, 10.0),
            ],
            5.0,
        );
        let before = volume(std::slice::from_ref(&l));
        let r =
            blend_edge(&l, edge(&l, DVec3::new(4.0, 4.0, 2.5)), Blend::Fillet(2.0), 1, 0).expect("fillet");
        assert_eq!(r.len(), 1);
        let exact = before + (4.0 - PI) * 5.0;
        assert!((volume(&r) - exact).abs() < 0.05, "{}", volume(&r));
    }

    /// The L-block's inside upright edge, at (20, 20), rounded to `big`, and the bottom
    /// edge of that round: a quarter circle about (20 + big, 20 + big).
    fn l_block_with_a_round(big: f64) -> (Solid, EdgeId) {
        let pts = [(0., 0.), (40., 0.), (40., 20.), (20., 20.), (20., 40.), (0., 40.)]
            .map(|p| DVec2::new(p.0, p.1));
        let l = prism(&pts, 10.0);
        let s = blend_edge(&l, edge(&l, DVec3::new(20., 20., 5.)), Blend::Fillet(big), 1, 0)
            .expect("round")
            .remove(0);
        let k = big * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
        let rim = edge(&s, DVec3::new(20. + k, 20. + k, 0.));
        (s, rim)
    }

    #[test]
    fn fillet_the_bottom_of_an_inside_round() {
        // #216: the round fills the L's inside corner, leaving a small piece of the bottom
        // between its arc and the corner, R (sqrt 2 - 1) across at the middle. The fit
        // check took that piece for the whole bottom and refused any fillet wider.
        let rounded = |big: f64| 12000.0 + 10.0 * big * big * (1.0 - PI / 4.0);
        for (big, r) in [(3.0, 1.0), (3.0, 2.0), (4.0, 2.0), (4.0, 3.5)] {
            let (s, rim) = l_block_with_a_round(big);
            let before = mass::exact_properties(&s).expect("volume").volume;
            assert!((before - rounded(big)).abs() / before < 1e-9, "{before} vs {}", rounded(big));
            let out =
                blend_edge(&s, rim, Blend::Fillet(r), 1, 10).unwrap_or_else(|e| panic!("{big} {r}: {e}"));
            assert_eq!(out.len(), 1);
            check::validate(&out[0]).expect("valid");
            // Pappus: the corner section (1 - pi/4) r^2, its centroid d out from the
            // round's wall, swept a quarter turn about the round's axis.
            let d = r * (10.0 - 3.0 * PI) / (12.0 - 3.0 * PI);
            let want = rounded(big) - (1.0 - PI / 4.0) * r * r * 0.5 * PI * (big + d);
            let v = mass::exact_properties(&out[0]).expect("volume").volume;
            assert!((v - want).abs() / want < 1e-9, "{big} {r}: {v} vs {want}");
        }
    }

    #[test]
    fn fillet_the_bottom_of_an_inside_round_too_tall_is_refused() {
        // Wider than the round is tall: still refused, with the round's height the limit.
        let (s, rim) = l_block_with_a_round(4.0);
        match blend_edge(&s, rim, Blend::Fillet(11.0), 1, 10) {
            Err(KernelError::BlendTooLarge { size, limit: Some(limit), .. }) => {
                assert_eq!(size, 11.0);
                assert!((limit - 10.0).abs() < 1e-4, "{limit}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn too_large_and_curved_edges_are_refused() {
        let c = cube(10.0);
        let e = edge(&c, DVec3::new(5.0, 0.0, 10.0));
        // The 10 mm cube's faces allow a round of at most 10 mm, setting back 10 into each.
        match blend_edge(&c, e, Blend::Fillet(20.0), 1, 0) {
            Err(KernelError::BlendTooLarge { edge, blend: "fillet", size, limit: Some(limit) }) => {
                assert_eq!((edge, size), (e, 20.0));
                assert!((limit - 10.0).abs() < 1e-4, "{limit}");
            }
            other => panic!("{other:?}"),
        }
        assert!(blend_edge(&c, e, Blend::Fillet(-1.0), 1, 0).is_err());
        let l = Loop2::new(vec![Segment::circle(DVec2::ZERO, 3.0)]);
        let r = build_regions(&[l]).expect("region");
        let cyl = extrude::extrude(&Frame::world(), &r[0], 0.0, 5.0).expect("cyl");
        // The rim fillets now, but not wider than the cylinder.
        let rim = edge(&cyl, DVec3::new(3.0, 0.0, 5.0));
        assert!(blend_edge(&cyl, rim, Blend::Fillet(1.0), 1, 0).is_ok());
        // The top of the radius 3 cylinder reaches 3 in from the rim.
        match blend_edge(&cyl, rim, Blend::Fillet(3.5), 1, 0) {
            Err(KernelError::BlendTooLarge { edge, size, limit: Some(limit), .. }) => {
                assert_eq!((edge, size), (rim, 3.5));
                assert!((limit - 3.0).abs() < 1e-4, "{limit}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Issue #200: a round swept by the rolling ball (every profile other than a circular
    /// arc) is refused when it would not fit on the faces, as a closed-form tool is,
    /// rather than cut into the part far from the edge. One that fits is still made.
    #[test]
    fn a_profiled_round_too_large_is_refused() {
        let c = cube(10.0);
        let e = edge(&c, DVec3::new(5.0, 0.0, 10.0));
        for profile in [Profile::ConicRho(0.5), Profile::ConicRadius(30.0), Profile::CurvatureContinuous] {
            let blend = Blend::Profiled { radius: 20.0, profile };
            match blend_edge(&c, e, blend, 1, 0) {
                Err(err @ KernelError::BlendTooLarge { edge, size: 20.0, limit: None, .. }) if edge == e => {
                    assert_eq!(
                        err.to_string(),
                        "a fillet of 20 does not fit on the faces next to this edge",
                        "{profile:?}"
                    )
                }
                other => panic!("{profile:?}: {other:?}"),
            }
        }
        // Rho 0.5 is a parabola, cutting r² / 6 from each section of the 10 mm edge.
        let fits = Blend::Profiled { radius: 3.0, profile: Profile::ConicRho(0.5) };
        let v = fine_volume(&blend_edge(&c, e, fits, 1, 0).expect("fits"));
        assert!((v - (1000.0 - 1.5 * 10.0)).abs() < 1e-6 * 1000.0, "{v}");
    }

    /// Volume finely tessellated, each solid checked valid and watertight.
    fn fine_volume(solids: &[Solid]) -> f64 {
        solids
            .iter()
            .map(|s| {
                check::validate(s).expect("valid");
                let m =
                    tess::tessellate(s, &tess::TessParams { chord: 1e-4, max_angle: 0.01 }).expect("tess");
                assert!(m.is_watertight());
                mass::properties(&m).volume
            })
            .sum()
    }

    fn cylinder(r: f64, h: f64) -> Solid {
        let l = Loop2::new(vec![Segment::circle(DVec2::ZERO, r)]);
        let reg = build_regions(&[l]).expect("region");
        extrude::extrude(&Frame::world(), &reg[0], 0.0, h).expect("cyl")
    }

    #[test]
    fn fillet_and_chamfer_a_cylinder_rim() {
        // A fillet of radius f round the top rim of a cylinder of radius R removes the
        // corner outside the arc (area f^2 (1 - pi / 4)) swept round its centroid, which
        // is f (10 - 3 pi) / (3 (4 - pi)) in from the edge (Pappus).
        let (big, f) = (3.0, 1.0);
        let cyl = cylinder(big, 5.0);
        let rim = edge(&cyl, DVec3::new(big, 0.0, 5.0));
        let r = blend_edge(&cyl, rim, Blend::Fillet(f), 7, 0).expect("fillet");
        let spandrel = f * f * (1.0 - PI / 4.0);
        let inset = f * (10.0 - 3.0 * PI) / (3.0 * (4.0 - PI));
        let x = big - inset;
        let want = PI * big * big * 5.0 - 2.0 * PI * x * spandrel;
        // Mostly round, so the tessellation's inscribed polygons (short by about the
        // square of the angle step over 6) set the tolerance.
        assert!((fine_volume(&r) - want).abs() / want < 5e-5, "{} vs {want}", fine_volume(&r));
        assert!(r[0].faces.iter().any(|f| f.owner == 7 && matches!(f.surface, Surface::Torus { .. })));
        // A chamfer: a right triangle of legs c, centroid c / 3 in from the rim.
        let c = 1.0;
        let r = blend_edge(&cyl, rim, Blend::Chamfer(c), 7, 0).expect("chamfer");
        let want = PI * big * big * 5.0 - 2.0 * PI * (big - c / 3.0) * (c * c / 2.0);
        assert!((fine_volume(&r) - want).abs() / want < 5e-5, "{} vs {want}", fine_volume(&r));
        assert!(r[0].faces.iter().any(|f| f.owner == 7 && matches!(f.surface, Surface::Cone { .. })));
    }

    #[test]
    fn fillet_a_hole_edge_and_a_boss_root() {
        use crate::boolean::{BoolOp, boolean};
        // A 20 x 20 x 6 block with a radius 3 hole: its top edge is convex, and filleting
        // it removes the same corner, now outside the edge's circle.
        let block = prism(
            &[
                DVec2::new(-10.0, -10.0),
                DVec2::new(10.0, -10.0),
                DVec2::new(10.0, 10.0),
                DVec2::new(-10.0, 10.0),
            ],
            6.0,
        );
        let hole = {
            let l = Loop2::new(vec![Segment::circle(DVec2::ZERO, 3.0)]);
            let reg = build_regions(&[l]).expect("region");
            extrude::extrude(&Frame::world(), &reg[0], -1.0, 7.0).expect("hole")
        };
        let holed = boolean(&block, &hole, BoolOp::Subtract).expect("hole").remove(0);
        let rim = edge(&holed, DVec3::new(3.0, 0.0, 6.0));
        let r = blend_edge(&holed, rim, Blend::Fillet(1.0), 1, 0).expect("fillet");
        let spandrel = 1.0 - PI / 4.0;
        let inset = (10.0 - 3.0 * PI) / (3.0 * (4.0 - PI));
        let x = 3.0 + inset;
        let want = (400.0 - 9.0 * PI) * 6.0 - 2.0 * PI * x * spandrel;
        assert!((fine_volume(&r) - want).abs() / want < 1e-5, "{} vs {want}", fine_volume(&r));
        // A boss on the block: the root edge is concave and its fillet adds material.
        let boss = {
            let l = Loop2::new(vec![Segment::circle(DVec2::new(0.0, 0.0), 4.0)]);
            let reg = build_regions(&[l]).expect("region");
            extrude::extrude(&Frame::world(), &reg[0], 6.0, 10.0).expect("boss")
        };
        let base = boolean(&block, &boss, BoolOp::Union).expect("union").remove(0);
        let root = edge(&base, DVec3::new(4.0, 0.0, 6.0));
        let r = blend_edge(&base, root, Blend::Fillet(1.0), 1, 0).expect("fillet");
        let x = 4.0 + inset;
        let want = 400.0 * 6.0 + 16.0 * PI * 4.0 + 2.0 * PI * x * spandrel;
        assert!((fine_volume(&r) - want).abs() / want < 1e-5, "{} vs {want}", fine_volume(&r));
    }

    /// The corner a fillet of radius 1 takes off (or fills): its area and how far its
    /// centroid lies in from the edge.
    fn spandrel() -> (f64, f64) {
        (1.0 - PI / 4.0, (10.0 - 3.0 * PI) / (3.0 * (4.0 - PI)))
    }

    /// A stadium: two half circles of radius `r` about (0, 0) and (`len`, 0), joined
    /// by straight sides.
    fn stadium(r: f64, len: f64) -> Loop2 {
        Loop2::new(vec![
            Segment::Line { a: DVec2::new(0.0, -r), b: DVec2::new(len, -r) },
            Segment::Arc { center: DVec2::new(len, 0.0), radius: r, start: -0.5 * PI, sweep: PI },
            Segment::Line { a: DVec2::new(len, r), b: DVec2::new(0.0, r) },
            Segment::Arc { center: DVec2::ZERO, radius: r, start: 0.5 * PI, sweep: PI },
        ])
    }

    #[test]
    fn fillet_an_arc_edge_between_flat_sides() {
        // A quarter disc of radius 10, 5 thick: filleting its round top edge takes the
        // corner off over a quarter turn, cut clean at the flat sides.
        let sector = Loop2::new(vec![
            Segment::Line { a: DVec2::ZERO, b: DVec2::new(10.0, 0.0) },
            Segment::Arc { center: DVec2::ZERO, radius: 10.0, start: 0.0, sweep: 0.5 * PI },
            Segment::Line { a: DVec2::new(0.0, 10.0), b: DVec2::ZERO },
        ]);
        let r = build_regions(&[sector]).expect("region");
        let s = extrude::extrude(&Frame::world(), &r[0], 0.0, 5.0).expect("sector");
        let mid = DVec3::new(10.0 * (PI / 4.0).cos(), 10.0 * (PI / 4.0).sin(), 5.0);
        let out = blend_edge(&s, edge(&s, mid), Blend::Fillet(1.0), 1, 0).expect("fillet");
        let (area, inset) = spandrel();
        let want = 25.0 * PI * 5.0 - area * 0.5 * PI * (10.0 - inset);
        assert!((fine_volume(&out) - want).abs() / want < 5e-5, "{} vs {want}", fine_volume(&out));
    }

    #[test]
    fn chamfer_a_stadium_all_round() {
        // As a fillet's, but the prisms and cones of a chamfer's closed form meet in a
        // curve the exact booleans do not trace (a plane along a cone's axis cuts it in
        // a hyperbola), so the run is swept instead. Pappus: the triangle c^2 / 2, its
        // centroid c / 3 in from each face.
        let (r, len, c) = (4.0, 10.0, 1.0);
        let reg = build_regions(&[stadium(r, len)]).expect("region");
        let s = extrude::extrude(&Frame::world(), &reg[0], 0.0, 5.0).expect("stadium");
        let edges: Vec<(EdgeId, u32)> = [
            DVec3::new(0.5 * len, -r, 5.0),
            DVec3::new(len + r, 0.0, 5.0),
            DVec3::new(0.5 * len, r, 5.0),
            DVec3::new(-r, 0.0, 5.0),
        ]
        .iter()
        .enumerate()
        .map(|(k, p)| (edge(&s, *p), 8 * k as u32))
        .collect();
        let out = blend_chain(&s, &edges, Blend::Chamfer(c), 1).expect("chamfer");
        let want = (2.0 * r * len + PI * r * r) * 5.0 - 0.5 * c * c * (2.0 * len + 2.0 * PI * (r - c / 3.0));
        let v = fine_volume(&out);
        // The ends' tessellation falls short by about 6e-6 at this chord, converging on
        // the value as the chord shrinks.
        assert!((v - want).abs() / want < 1e-5, "{v} vs {want}");
    }

    #[test]
    fn fillet_a_stadium_all_round() {
        // Its four top edges run smoothly one into the next, so they are blended as one
        // run: each edge's tool stops where its edge runs on, and the rounds meet
        // without a step. The corner comes off along the straight sides and round a
        // whole turn at the ends.
        let (r, len) = (4.0, 10.0);
        let reg = build_regions(&[stadium(r, len)]).expect("region");
        let mut s = extrude::extrude(&Frame::world(), &reg[0], 0.0, 5.0).expect("stadium");
        let edges: Vec<EdgeId> = [
            DVec3::new(0.5 * len, -r, 5.0),
            DVec3::new(len + r, 0.0, 5.0),
            DVec3::new(0.5 * len, r, 5.0),
            DVec3::new(-r, 0.0, 5.0),
        ]
        .map(|p| edge(&s, p))
        .to_vec();
        let run = smooth_run(&s, edges[0], &edges);
        assert_eq!(run.len(), 4);
        let tagged: Vec<(EdgeId, u32)> = run.iter().enumerate().map(|(k, e)| (*e, 8 * k as u32)).collect();
        s = blend_chain(&s, &tagged, Blend::Fillet(1.0), 1).expect("fillet").remove(0);
        let (area, inset) = spandrel();
        let whole = (2.0 * r * len + PI * r * r) * 5.0;
        let want = whole - area * (2.0 * len + 2.0 * PI * (r - inset));
        assert!(
            (fine_volume(std::slice::from_ref(&s)) - want).abs() / want < 5e-5,
            "{} vs {want}",
            fine_volume(std::slice::from_ref(&s))
        );
        assert_eq!(check::genus(&s).expect("valid"), 0);
    }

    #[test]
    fn fillet_a_stadium_pocket_floor() {
        // A stadium pocket 3 deep in a block: the floor's edges are concave, and their
        // fillets (one run) fill the corner along the sides and round the ends.
        use crate::boolean::{BoolOp, boolean};
        let (r, len) = (4.0, 10.0);
        let block = prism(
            &[
                DVec2::new(-10.0, -10.0),
                DVec2::new(20.0, -10.0),
                DVec2::new(20.0, 10.0),
                DVec2::new(-10.0, 10.0),
            ],
            6.0,
        );
        let reg = build_regions(&[stadium(r, len)]).expect("region");
        let pocket = extrude::extrude(&Frame::world(), &reg[0], 3.0, 7.0).expect("pocket");
        let mut s = boolean(&block, &pocket, BoolOp::Subtract).expect("pocket").remove(0);
        let edges: Vec<EdgeId> = [
            DVec3::new(0.5 * len, -r, 3.0),
            DVec3::new(len + r, 0.0, 3.0),
            DVec3::new(0.5 * len, r, 3.0),
            DVec3::new(-r, 0.0, 3.0),
        ]
        .map(|p| edge(&s, p))
        .to_vec();
        let run = smooth_run(&s, edges[0], &edges);
        assert_eq!(run.len(), 4);
        let tagged: Vec<(EdgeId, u32)> = run.iter().enumerate().map(|(k, e)| (*e, 8 * k as u32)).collect();
        s = blend_chain(&s, &tagged, Blend::Fillet(1.0), 1).expect("fillet").remove(0);
        let (area, inset) = spandrel();
        let before = 30.0 * 20.0 * 6.0 - (2.0 * r * len + PI * r * r) * 3.0;
        let want = before + area * (2.0 * len + 2.0 * PI * (r - inset));
        assert!(
            (fine_volume(std::slice::from_ref(&s)) - want).abs() / want < 1e-5,
            "{} vs {want}",
            fine_volume(std::slice::from_ref(&s))
        );
    }
}

#[cfg(test)]
mod propagation_tests {
    use super::*;
    use crate::{mass, tess};

    fn cube(s: f64) -> Solid {
        let p = [DVec2::ZERO, DVec2::new(s, 0.0), DVec2::new(s, s), DVec2::new(0.0, s)];
        let l = Loop2::new((0..4).map(|i| Segment::Line { a: p[i], b: p[(i + 1) % 4] }).collect());
        let r = build_regions(&[l]).expect("region");
        extrude::extrude(&Frame::world(), &r[0], 0.0, s).expect("cube")
    }

    fn volume(solids: &[Solid]) -> f64 {
        solids
            .iter()
            .map(|s| {
                crate::check::validate(s).expect("valid");
                let m =
                    tess::tessellate(s, &tess::TessParams { chord: 1e-4, max_angle: 0.01 }).expect("tess");
                assert!(m.is_watertight());
                mass::properties(&m).volume
            })
            .sum()
    }

    fn edge(s: &Solid, p: DVec3) -> EdgeId {
        edge_near(s, p, 1e-6).expect("edge")
    }

    #[test]
    fn creases_and_tangent_edges() {
        // A cube's edges are all convex creases; a rounded edge's contact edges are not.
        let c = cube(10.0);
        assert!((0..c.edges.len()).all(|i| crease(&c, EdgeId(i as u32)) == Some(true)));
        let front = edge(&c, DVec3::new(5.0, 0.0, 10.0));
        let r = blend_edge(&c, front, Blend::Fillet(3.0), 1, 0).expect("fillet").remove(0);
        let contact = edge(&r, DVec3::new(5.0, 3.0, 10.0));
        assert_eq!(crease(&r, contact), None);
        // From the top right edge: on round the first round's end, down the front right
        // edge, and no further (it meets the bottom at a corner).
        let seed = edge(&r, DVec3::new(10.0, 6.0, 10.0));
        let found = tangent_edges(&r, &[seed]);
        let arc = edge(&r, DVec3::new(10.0, 3.0 - 3.0 * (PI / 4.0).sin(), 7.0 + 3.0 * (PI / 4.0).cos()));
        let down = edge(&r, DVec3::new(10.0, 0.0, 3.0));
        assert_eq!(found, vec![seed, arc, down]);
        // On the plain cube nothing runs on smoothly from an edge.
        assert_eq!(tangent_edges(&c, &[front]), vec![front]);
    }

    #[test]
    fn a_round_carried_on_round_an_earlier_one() {
        // Round the front top edge (r1), then the right top edge (r2) and the edges it runs
        // smoothly on into: the first round's end and the front right edge. The ball rolls
        // 10 - r1 along the top, a quarter turn round the first round's axis, and 10 - r1
        // down. Smaller than the first round: a torus round its end. Equal: a sphere. Over
        // half of it: a torus that would cut through itself, so the run is swept instead.
        let area = |s: f64| s * s * (1.0 - PI / 4.0);
        let inset = |s: f64| s * (10.0 - 3.0 * PI) / (3.0 * (4.0 - PI));
        for (r1, r2) in [(3.0, 1.0), (2.0, 2.0), (2.0, 1.5)] {
            let c = cube(10.0);
            let front = edge(&c, DVec3::new(5.0, 0.0, 10.0));
            let r = blend_edge(&c, front, Blend::Fillet(r1), 1, 0).expect("fillet").remove(0);
            let seed = edge(&r, DVec3::new(10.0, 6.0, 10.0));
            let run = tangent_edges(&r, &[seed]);
            assert_eq!(run.len(), 3);
            let tagged: Vec<(EdgeId, u32)> = run.iter().map(|e| (*e, 8)).collect();
            let out = blend_chain(&r, &tagged, Blend::Fillet(r2), 2).expect("propagated");
            // Round the first round's axis the spandrel lies r1 less its inset from it.
            let turn = 0.5 * PI * area(r2) * (r1 - inset(r2));
            let want = 1000.0 - 10.0 * area(r1) - 2.0 * (10.0 - r1) * area(r2) - turn;
            let v = volume(&out);
            // The curved pieces' tessellation falls short by about 2e-6 at this chord (and
            // converges on the value as the chord shrinks).
            assert!((v - want).abs() / want < 3e-6, "{r1} then {r2}: {v} vs {want}");
        }
        // A second round larger than the first cannot roll round it.
        let c = cube(10.0);
        let r =
            blend_edge(&c, edge(&c, DVec3::new(5.0, 0.0, 10.0)), Blend::Fillet(1.0), 1, 0).expect("fillet");
        let seed = edge(&r[0], DVec3::new(10.0, 6.0, 10.0));
        let tagged: Vec<(EdgeId, u32)> = tangent_edges(&r[0], &[seed]).iter().map(|e| (*e, 8)).collect();
        assert!(blend_chain(&r[0], &tagged, Blend::Fillet(2.0), 2).is_err());
        // Without propagation the round stops where its edge runs on, as before.
        let c = cube(10.0);
        let r =
            blend_edge(&c, edge(&c, DVec3::new(5.0, 0.0, 10.0)), Blend::Fillet(3.0), 1, 0).expect("fillet");
        let seed = edge(&r[0], DVec3::new(10.0, 6.0, 10.0));
        let v = volume(&blend_edge(&r[0], seed, Blend::Fillet(1.0), 2, 8).expect("alone"));
        let want = 1000.0 - 10.0 * area(3.0) - 7.0 * area(1.0);
        assert!((v - want).abs() / want < 3e-6, "{v} vs {want}");
    }
}
