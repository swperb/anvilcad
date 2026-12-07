//! Lips and grooves: a thin wall standing on the rim of one half of a case, and the step
//! cut into the rim of the other half that it sits in.
//!
//! The behaviour follows the specification in `docs/re/fastening-features.md` ("Lips and
//! grooves"). Each picked flat face is a rim. Its inner or outer boundary is offset across
//! the face by the band's width, and the band between the two is extruded out of the face
//! (a lip) or into it (a groove). Lines stay lines and arcs stay arcs, so the exact kernel
//! builds every face exactly.

use crate::document::*;
use crate::exact::face_id;
use crate::failure::Cause;
use crate::kernel::ExactKernel;
use crate::rebuild::{apply, BuildState, ExactBody, EXACT};
use crate::refgeom::{num_text as n, value};
use anvil_kernel::offset::offset_chain;
use anvil_kernel::profile::point_in_polygon;
use anvil_kernel::{FaceId, Frame, Loop2, Profile, Seg2, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Whether the feature adds a lip or cuts a groove.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LipOrGroove {
    /// A wall standing up from the rim.
    #[default]
    Lip,
    /// A step cut down into the rim, for the other half's lip.
    Groove,
}

impl LipOrGroove {
    pub const ALL: [LipOrGroove; 2] = [LipOrGroove::Lip, LipOrGroove::Groove];

    pub fn label(&self) -> &'static str {
        match self {
            LipOrGroove::Lip => "Lip",
            LipOrGroove::Groove => "Groove",
        }
    }
}

/// Which boundary of the rim face the band runs along.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RimEdge {
    /// The face's largest inner boundary: the opening of a shell.
    #[default]
    Inner,
    /// The face's outer boundary.
    Outer,
}

impl RimEdge {
    pub const ALL: [RimEdge; 2] = [RimEdge::Inner, RimEdge::Outer];

    pub fn label(&self) -> &'static str {
        match self {
            RimEdge::Inner => "Inner edge",
            RimEdge::Outer => "Outer edge",
        }
    }
}

/// The width of a new lip, in millimetres.
pub const DEFAULT_WIDTH: f64 = 1.2;
/// The height of a new lip.
pub const DEFAULT_HEIGHT: f64 = 2.0;
/// The clearance beside a new lip.
pub const DEFAULT_CLEARANCE: f64 = 0.2;
/// The gap above a new lip.
pub const DEFAULT_GAP: f64 = 0.2;

/// A lip or a groove along the inner or outer edge of flat rim faces. Both are set by the
/// lip's size and two clearances, so the two halves of a case are given the same numbers:
/// a lip is `width` wide and `height` high, a groove `width + clearance` wide and
/// `height + gap` deep.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LipGrooveFeature {
    pub kind: LipOrGroove,
    /// The rim faces, each flat.
    pub faces: Vec<FaceId>,
    pub edge: RimEdge,
    /// The lip's width across the rim, from the edge.
    pub width: Dim,
    /// How far the lip stands up from the rim.
    pub height: Dim,
    /// The spacing beside the lip: the groove is this much wider.
    pub clearance: Dim,
    /// The gap above the lip: the groove is this much deeper.
    pub gap: Dim,
}

impl LipGrooveFeature {
    /// A lip or groove of the default size on `faces`, at their inner edge.
    pub fn new(kind: LipOrGroove, faces: Vec<FaceId>) -> LipGrooveFeature {
        LipGrooveFeature {
            kind,
            faces,
            edge: RimEdge::Inner,
            width: Dim::Value(DEFAULT_WIDTH),
            height: Dim::Value(DEFAULT_HEIGHT),
            clearance: Dim::Value(DEFAULT_CLEARANCE),
            gap: Dim::Value(DEFAULT_GAP),
        }
    }

    pub(crate) fn dependencies(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.faces.iter().map(|f| f.feature).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The lip's size and the groove's, checked: `(lip width, lip height, groove width,
    /// groove depth)`.
    pub fn sizes(&self, vars: &BTreeMap<String, f64>) -> Result<[f64; 4], Cause> {
        let w = value(&self.width, vars, "width")?;
        let h = value(&self.height, vars, "height")?;
        let c = value(&self.clearance, vars, "clearance")?;
        let g = value(&self.gap, vars, "gap")?;
        for (what, v) in [("width", w), ("height", h)] {
            if !(v.is_finite() && v > 0.0) {
                return Err(Cause::told(
                    format!("the {what} ({} mm) must be more than 0", n(v)),
                    format!("Give the lip a {what} above 0."),
                ));
            }
        }
        for (what, v) in [("clearance", c), ("gap", g)] {
            if !(v.is_finite() && v >= 0.0) {
                return Err(Cause::told(
                    format!("the {what} ({} mm) cannot be less than 0", n(v)),
                    format!("Give a {what} of 0 for a tight fit, or more for room between the halves."),
                ));
            }
        }
        Ok([w, h, w + c, h + g])
    }

    /// The band this feature makes, `(width, z0, z1)` along the rim's outward normal: a
    /// lip above the rim, a groove below it.
    fn band(&self, vars: &BTreeMap<String, f64>) -> Result<(f64, f64, f64), Cause> {
        let [w, h, gw, gd] = self.sizes(vars)?;
        Ok(match self.kind {
            LipOrGroove::Lip => (w, 0.0, h),
            LipOrGroove::Groove => (gw, -gd, 0.0),
        })
    }
}

/// Added to the source of each segment on the band's far side, so its faces are named
/// apart from the faces along the edge.
const FAR_TAG: u32 = 1 << 20;

fn with_source(s: Seg2, source: u32) -> Seg2 {
    match s {
        Seg2::Line { a, b, .. } => Seg2::Line { a, b, source },
        Seg2::Arc { center, radius, start, sweep, .. } => Seg2::Arc { center, radius, start, sweep, source },
        Seg2::Ellipse { center, a, b, rotation, start, sweep, .. } => {
            Seg2::Ellipse { center, a, b, rotation, start, sweep, source }
        }
        Seg2::Cubic { p, .. } => Seg2::Cubic { p, source },
    }
}

/// The face's boundaries from the exact body, in `frame`'s plane, each with the face on its
/// left: the outer boundary first. Only lines and round edges square to the face are
/// read; any other edge is refused.
fn exact_loops(body: &ExactBody, face: usize, frame: &Frame) -> Result<Vec<Vec<Seg2>>, String> {
    let k = |p: glam::DVec3| Vec3 { x: p.x, y: p.y, z: p.z };
    let to2 = |p: glam::DVec3| frame.to_local(k(p));
    let f = body.faces.get(face).ok_or("the face is missing")?;
    let mut out = Vec::new();
    for lp in f.loops() {
        let mut segs = Vec::new();
        for c in &lp.coedges {
            let e = body.edge(c.edge).ok_or("an edge is missing")?;
            let (t0, t1) = if c.reversed { (e.t1, e.t0) } else { (e.t0, e.t1) };
            let source = segs.len() as u32;
            segs.push(match &e.curve {
                anvil_brep::Curve::Line { .. } => {
                    Seg2::Line { a: to2(e.curve.eval(t0)), b: to2(e.curve.eval(t1)), source }
                }
                anvil_brep::Curve::Circle { frame: cf, radius } if k(cf.z).cross(frame.z).length() < 1e-9 => {
                    let center = to2(cf.origin);
                    let turn = if k(cf.z).dot(frame.z) > 0.0 { 1.0 } else { -1.0 };
                    Seg2::Arc {
                        center,
                        radius: *radius,
                        start: (to2(e.curve.eval(t0)) - center).angle(),
                        sweep: (t1 - t0) * turn,
                        source,
                    }
                }
                _ => return Err("the rim has an edge that is not a line or a circular arc".into()),
            });
        }
        out.push(segs);
    }
    Ok(out)
}

/// The face's boundaries from the faceted body, in `frame`'s plane, each with the face on
/// its left: the outer boundary first. Round edges come as runs of short lines.
fn faceted_loops(body: &anvil_kernel::Solid, f: FaceId, frame: &Frame) -> Result<Vec<Vec<Seg2>>, Cause> {
    let mut pieces: Vec<(Vec2, Vec2)> = body
        .model_edges()
        .into_iter()
        .filter(|m| m.faces.a == f || m.faces.b == f)
        .map(|m| (frame.to_local(m.seg[0]), frame.to_local(m.seg[1])))
        .collect();
    let broken = || {
        Cause::told(
            "the rim face's edges do not close up, so its boundary cannot be followed",
            "Pick the rim face again; if it keeps failing, report it with the part attached.",
        )
    };
    let mut loops: Vec<Vec<Vec2>> = Vec::new();
    while let Some((a, b)) = pieces.pop() {
        let mut pts = vec![a, b];
        loop {
            let end = pts[pts.len() - 1];
            if end.distance(pts[0]) < 1e-6 {
                pts.pop();
                break;
            }
            let i = pieces
                .iter()
                .position(|(p, q)| p.distance(end) < 1e-6 || q.distance(end) < 1e-6)
                .ok_or_else(broken)?;
            let (p, q) = pieces.swap_remove(i);
            pts.push(if p.distance(end) < 1e-6 { q } else { p });
        }
        if pts.len() >= 3 {
            loops.push(pts);
        }
    }
    if loops.is_empty() {
        return Err(broken());
    }
    let area = |p: &[Vec2]| anvil_kernel::profile::polygon_signed_area(p);
    loops.sort_by(|a, b| area(b).abs().total_cmp(&area(a).abs()));
    Ok(loops
        .into_iter()
        .enumerate()
        .map(|(i, mut pts)| {
            // The outer boundary counter-clockwise, the holes clockwise.
            if (area(&pts) > 0.0) != (i == 0) {
                pts.reverse();
            }
            let n = pts.len();
            (0..n).map(|k| Seg2::Line { a: pts[k], b: pts[(k + 1) % n], source: k as u32 }).collect()
        })
        .collect())
}

/// Points along a segment, its ends and between them, for checking where it runs.
fn points_on(s: &Seg2, out: &mut Vec<Vec2>) {
    match *s {
        Seg2::Line { a, b, .. } => out.extend((0..8).map(|i| a + (b - a) * (i as f64 / 8.0))),
        _ => s.sample(1e-3, out),
    }
}

fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let ab = b - a;
    let len2 = ab.dot(ab);
    let t = if len2 < 1e-24 { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    p.distance(a + ab * t)
}

/// The band `width` across the rim from its `edge`, as a profile in the rim's plane.
/// `what` names the band ("lip" or "groove") for messages.
fn band_profile(loops: &[Vec<Seg2>], edge: RimEdge, width: f64, what: &str) -> Result<Profile, Cause> {
    let area = |s: &[Seg2]| Loop2::new(s.to_vec()).signed_area().abs();
    let chosen = match edge {
        RimEdge::Outer => 0,
        RimEdge::Inner => (1..loops.len())
            .max_by(|&a, &b| area(&loops[a]).total_cmp(&area(&loops[b])))
            .ok_or_else(|| {
                Cause::told(
                    "the rim face has no inner edge: it is not the rim of an opening",
                    "Pick Outer edge, or pick the flat rim round the opening of a shelled part.",
                )
            })?,
    };
    let edge_segs: Vec<Seg2> =
        loops[chosen].iter().enumerate().map(|(i, s)| with_source(*s, i as u32)).collect();
    // The face is on the left of each boundary, so the band runs to the left.
    let far = offset_chain(&edge_segs, true, -width).map_err(|e| match e {
        anvil_kernel::offset::OffsetError::Collapsed => Cause::told(
            format!("the {what} is {} mm wide, more than a round corner of its edge allows", n(width)),
            format!("Make the {what} narrower than the corner's radius, or pick the other edge."),
        ),
        _ => Cause::told(
            format!("the {what} cannot follow the rim's edge: {e}"),
            "Pick a rim whose edges are lines and circular arcs.",
        ),
    })?;
    let far: Vec<Seg2> = far.into_iter().map(|s| with_source(s, s.source() + FAR_TAG)).collect();

    // The far side must stay on the face, clear of its other boundaries.
    let polys: Vec<Vec<Vec2>> = loops.iter().map(|l| Loop2::new(l.clone()).polyline(1e-4)).collect();
    let mut pts = Vec::new();
    for s in &far {
        points_on(s, &mut pts);
    }
    let on_face = |p: Vec2| {
        point_in_polygon(p, &polys[0])
            && polys[1..].iter().enumerate().all(|(i, h)| i + 1 == chosen || !point_in_polygon(p, h))
    };
    let clear = |p: Vec2| {
        polys.iter().enumerate().filter(|(i, _)| *i != chosen).all(|(_, poly)| {
            (0..poly.len()).all(|k| distance_to_segment(p, poly[k], poly[(k + 1) % poly.len()]) > 1e-6)
        })
    };
    if !pts.iter().all(|&p| on_face(p) && clear(p)) {
        return Err(Cause::told(
            format!("the {what} is {} mm wide, which runs off the rim face past its other edge", n(width)),
            match what {
                "groove" => {
                    "Make the width plus the clearance less than the rim is wide, or pick the other edge."
                }
                _ => "Make the width less than the rim is wide, or pick the other edge.",
            },
        ));
    }
    let (a, b) = (Loop2::new(edge_segs), Loop2::new(far));
    Ok(if a.signed_area().abs() >= b.signed_area().abs() {
        Profile::new(a, vec![b])
    } else {
        Profile::new(b, vec![a])
    })
}

impl Document {
    /// Adds the lip, or cuts the groove, along each picked rim; see
    /// `docs/re/fastening-features.md` ("Lips and grooves").
    pub(crate) fn rebuild_lip_groove(
        &self,
        id: u32,
        lg: &LipGrooveFeature,
        st: &mut BuildState,
    ) -> Result<(), Cause> {
        let what = match lg.kind {
            LipOrGroove::Lip => "lip",
            LipOrGroove::Groove => "groove",
        };
        if lg.faces.is_empty() {
            return Err(Cause::told(
                format!("no rim face is picked for the {what}"),
                "Edit it and click the flat rim face of the part, such as the top of a shelled box's walls.",
            ));
        }
        let (width, z0, z1) = lg.band(&st.variables)?;
        let op = match lg.kind {
            LipOrGroove::Lip => BodyOp::Boss,
            LipOrGroove::Groove => BodyOp::Cut,
        };

        // Each rim's plane and band, from the exact bodies when the part is exact.
        let mut bands = Vec::new();
        let mut exact_ok = st.exact.is_some();
        for &f in &lg.faces {
            if st.body.face_polygons(f).next().is_none() {
                return Err(Cause::told(
                    format!("a rim face picked for the {what} is no longer on the part"),
                    "Edit it and pick the rim face again; an earlier change may have removed it.",
                ));
            }
            let frame = st.body.planar_face_frame(f).ok_or_else(|| {
                Cause::told(
                    format!("a rim face picked for the {what} is not flat"),
                    "Pick a flat rim face; curved rims are not supported yet.",
                )
            })?;
            let exact = st.exact.as_ref().and_then(|bodies| {
                bodies.iter().find_map(|b| {
                    let fi = b.faces.iter().position(|x| face_id(x) == f)?;
                    Some(exact_loops(b, fi, &frame))
                })
            });
            let loops = match exact {
                Some(Ok(loops)) => loops,
                Some(Err(reason)) => {
                    exact_ok = false;
                    st.leave_exact_for(id, &reason);
                    faceted_loops(&st.body, f, &frame)?
                }
                None => {
                    exact_ok = false;
                    faceted_loops(&st.body, f, &frame)?
                }
            };
            bands.push((f, frame, band_profile(&loops, lg.edge, width, what)?));
        }

        // Exactly, on the body each rim belongs to only, so a lip on one body of a
        // multibody part neither joins nor cuts the body it fits into.
        let done = exact_ok
            && st.exact_step(id, |bodies| {
                let mut now = bodies.to_vec();
                for (f, frame, profile) in &bands {
                    let bi = now
                        .iter()
                        .position(|b| b.faces.iter().any(|x| face_id(x) == *f))
                        .ok_or("a rim face is no longer on the part")?;
                    let mut body = vec![now[bi].clone()];
                    for t in EXACT.extrude(std::slice::from_ref(profile), frame, z0, z1, id)? {
                        body = EXACT.combine(&body, &t, op)?;
                    }
                    now.splice(bi..=bi, body);
                }
                Ok(now)
            });
        if !done {
            for (_, frame, profile) in &bands {
                let tool = anvil_kernel::build::extrude(std::slice::from_ref(profile), frame, z0, z1, id)?;
                apply(&mut st.body, &tool, op)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::v2;

    /// A `w` x `d` x 20 box on the Front plane, shelled to `t` with its top open, and the
    /// rim face.
    fn shelled_box(w: f64, d: f64, t: f64) -> (Document, FaceId) {
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Front);
        sf.sketch.add_rectangle(v2(0.0, 0.0), v2(w, d));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        let ex = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            depth: Dim::Value(20.0),
            ..Default::default()
        }));
        let top = FaceId { feature: ex, index: FaceId::END_CAP };
        doc.add_feature(FeatureKind::Shell(ShellFeature { remove: vec![top], thickness: Dim::Value(t) }));
        (doc, top)
    }

    fn exact_volume(st: &BuildState) -> f64 {
        st.exact
            .as_ref()
            .expect("the part should still be exact")
            .iter()
            .map(|b| {
                let p = anvil_brep::tess::TessParams { chord: 1e-4, max_angle: 0.005 };
                anvil_brep::mass::properties(&anvil_brep::tess::tessellate(b, &p).expect("tess")).volume
            })
            .sum()
    }

    /// The part's volume before and after `lg`, checked to stay one exact body.
    fn volumes(mut doc: Document, lg: LipGrooveFeature) -> (f64, f64, BuildState) {
        let before = exact_volume(&doc.rebuild());
        doc.add_feature(FeatureKind::LipGroove(lg));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert_eq!(st.faceted_from, None, "every face of a lip or groove is exact");
        assert_eq!(st.exact.as_ref().map(Vec::len), Some(1));
        (before, exact_volume(&st), st)
    }

    fn error_of(mut doc: Document, lg: LipGrooveFeature) -> String {
        let id = doc.add_feature(FeatureKind::LipGroove(lg));
        let st = doc.rebuild();
        assert_eq!(st.errors.len(), 1, "{:?}", st.errors);
        let e = st.errors.get(&id).expect("the feature should fail");
        format!("{} {}", e.cause, e.suggestion)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-6 * b.abs().max(1.0)
    }

    #[test]
    fn lip_at_the_inner_edge_of_a_shelled_box() {
        let (doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let (before, after, st) = volumes(doc, LipGrooveFeature::new(LipOrGroove::Lip, vec![rim]));
        let added = 2.0 * (57.4 * 37.4 - 55.0 * 35.0);
        assert!(close(after - before, added), "{} vs {added}", after - before);
        let b = st.body.bounds();
        assert!((b.max.z - 22.0).abs() < 1e-9, "the lip's top is 2 above the rim: {}", b.max.z);
        // The lip is flush with the inside of the wall: the opening is still 55 x 35.
        assert!((b.min.x - 0.0).abs() < 1e-9 && (b.max.x - 60.0).abs() < 1e-9);
    }

    #[test]
    fn groove_at_the_inner_edge_is_wider_and_deeper_by_the_clearances() {
        let (doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let (before, after, _) = volumes(doc, LipGrooveFeature::new(LipOrGroove::Groove, vec![rim]));
        let removed = 2.2 * (57.8 * 37.8 - 55.0 * 35.0);
        assert!(close(before - after, removed), "{} vs {removed}", before - after);
    }

    #[test]
    fn lip_at_the_outer_edge() {
        let (doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let lg = LipGrooveFeature {
            edge: RimEdge::Outer,
            width: Dim::Value(1.0),
            height: Dim::Value(3.0),
            ..LipGrooveFeature::new(LipOrGroove::Lip, vec![rim])
        };
        let (before, after, _) = volumes(doc, lg);
        let added = 3.0 * (60.0 * 40.0 - 58.0 * 38.0);
        assert!(close(after - before, added), "{} vs {added}", after - before);
    }

    #[test]
    fn groove_on_a_round_shell_stays_exact() {
        // The rim is a ring from radius 17 to 20.
        let (doc, top) = round_shell();
        let (before, after, _) = volumes(doc, LipGrooveFeature::new(LipOrGroove::Groove, vec![top]));
        let pi = std::f64::consts::PI;
        let removed = pi * (18.4f64.powi(2) - 17.0f64.powi(2)) * 2.2;
        assert!((before - after - removed).abs() < 1e-4 * removed, "{} vs {removed}", before - after);
    }

    /// A cylinder 40 across and 15 high shelled to 3 with its top open, and its rim.
    fn round_shell() -> (Document, FaceId) {
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Front);
        let c = sf.sketch.add_point(v2(0.0, 0.0));
        sf.sketch.add_circle(c, 20.0);
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        let ex = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            depth: Dim::Value(15.0),
            ..Default::default()
        }));
        let top = FaceId { feature: ex, index: FaceId::END_CAP };
        doc.add_feature(FeatureKind::Shell(ShellFeature { remove: vec![top], thickness: Dim::Value(3.0) }));
        (doc, top)
    }

    #[test]
    fn groove_on_a_faceted_part() {
        // An elliptical dome under the floor moves the part to the faceted kernel first.
        let (mut doc, rim) = round_shell();
        doc.add_feature(FeatureKind::Dome(crate::modify::DomeFeature {
            faces: vec![FaceId { feature: rim.feature, index: FaceId::START_CAP }],
            height: Dim::Value(4.0),
            reverse: false,
            elliptical: true,
        }));
        let before = doc.rebuild().body.mass_properties().volume;
        doc.add_feature(FeatureKind::LipGroove(LipGrooveFeature::new(LipOrGroove::Groove, vec![rim])));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert!(st.exact.is_none(), "the part is faceted");
        let removed = std::f64::consts::PI * (18.4f64.powi(2) - 17.0f64.powi(2)) * 2.2;
        let got = before - st.body.mass_properties().volume;
        assert!((got - removed).abs() < 1e-2 * removed, "{got} vs {removed}");
    }

    #[test]
    fn lip_joins_only_the_body_its_rim_is_on() {
        // A solid lid as a body of its own, sitting on the shelled box's rim.
        let (mut doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let mut sf = SketchFeature::new(PlaneRef::Front);
        sf.sketch.add_rectangle(v2(0.0, 0.0), v2(60.0, 40.0));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            depth: Dim::Value(10.0),
            start_offset: Some(Dim::Value(20.0)),
            merge: false,
            ..Default::default()
        }));
        let st = doc.rebuild();
        assert_eq!(st.exact.as_ref().map(Vec::len), Some(2), "{:?}", st.errors);
        let before = exact_volume(&st);
        doc.add_feature(FeatureKind::LipGroove(LipGrooveFeature::new(LipOrGroove::Lip, vec![rim])));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert_eq!(st.exact.as_ref().map(Vec::len), Some(2), "the lip does not join the lid");
        // Summed body by body, the lip's volume counts once even though it overlaps the lid.
        let added = 2.0 * (57.4 * 37.4 - 55.0 * 35.0);
        assert!(close(exact_volume(&st) - before, added), "{}", exact_volume(&st) - before);
    }

    #[test]
    fn errors_say_what_is_wrong() {
        let (doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let lip = LipGrooveFeature::new(LipOrGroove::Lip, vec![rim]);
        let e = error_of(doc.clone(), LipGrooveFeature { width: Dim::Value(2.5), ..lip.clone() });
        assert!(e.contains("2.5 mm wide, which runs off the rim face"), "{e}");
        // A groove's clearance counts towards its width.
        let groove = LipGrooveFeature {
            width: Dim::Value(2.0),
            clearance: Dim::Value(0.6),
            ..LipGrooveFeature::new(LipOrGroove::Groove, vec![rim])
        };
        let e = error_of(doc.clone(), groove);
        assert!(e.contains("2.6 mm wide") && e.contains("width plus the clearance"), "{e}");
        let e = error_of(doc.clone(), LipGrooveFeature { height: Dim::Value(0.0), ..lip.clone() });
        assert!(e.contains("height (0 mm) must be more than 0"), "{e}");
        let e = error_of(doc.clone(), LipGrooveFeature { gap: Dim::Value(-1.0), ..lip.clone() });
        assert!(e.contains("gap (-1 mm) cannot be less than 0"), "{e}");
        let e = error_of(doc.clone(), LipGrooveFeature { faces: vec![], ..lip.clone() });
        assert!(e.contains("no rim face is picked"), "{e}");
        let gone = FaceId { feature: rim.feature, index: 99 };
        let e = error_of(doc.clone(), LipGrooveFeature { faces: vec![gone], ..lip.clone() });
        assert!(e.contains("no longer on the part"), "{e}");
        // The floor inside the box has no opening in it.
        let floor = FaceId { feature: rim.feature, index: FaceId::START_CAP };
        let e = error_of(doc, LipGrooveFeature { faces: vec![floor], ..lip });
        assert!(e.contains("has no inner edge"), "{e}");
    }

    #[test]
    fn faceted_loops_follow_the_same_rim() {
        let (mut doc, rim) = shelled_box(60.0, 40.0, 2.5);
        let st = doc.rebuild();
        let frame = st.body.planar_face_frame(rim).expect("flat rim");
        let loops = faceted_loops(&st.body, rim, &frame).expect("loops");
        assert_eq!(loops.len(), 2);
        let p = band_profile(&loops, RimEdge::Inner, 1.2, "lip").expect("band");
        assert!(close(p.area(), 57.4 * 37.4 - 55.0 * 35.0), "{}", p.area());
    }
}
