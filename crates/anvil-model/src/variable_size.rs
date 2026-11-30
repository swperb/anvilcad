//! Variable fillets and chamfers: sizes set at the vertices of the edges and at points
//! along them, the size between following from them (issue #144). The behaviour is
//! specified in `docs/re/variable-size-blends.md`.
//!
//! A vertex is named by its edge and the face that meets the edge there, so the name
//! survives a rebuild as well as the face names do. A point along an edge is a percentage
//! of the edge's length from one of its ends, named the same way. Edges with no end
//! vertices (a hole's rim) are not supported yet: a point on them could only be measured
//! from the curve's seam, which moves when the model changes.

use crate::document::Dim;
use crate::exact::{face_id, find_edges};
use crate::kernel::{BlendRefusal, SizeAt, VariableLaw};
use anvil_brep as brep;
use anvil_kernel::{EdgeRef, FaceId, Solid, Vec3};
use serde::{Deserialize, Serialize};

/// Points along each edge, between its vertices, when variable size is turned on.
pub const DEFAULT_POINTS: usize = 3;

/// The sizes of a variable fillet or chamfer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VariableSize {
    /// The vertices of the selected edges, then points along them.
    pub stations: Vec<SizeStation>,
    /// The size changes smoothly through the stations, rather than in straight steps
    /// between them.
    #[serde(default)]
    pub smooth: bool,
}

/// A size set at a vertex of an edge, or at a point along it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SizeStation {
    pub edge: EdgeRef,
    /// The face meeting the edge at the end the station is measured from.
    pub from: FaceId,
    /// How far along the edge from that end, as a percentage of its length: 0 at the
    /// vertex there, strictly between 0 and 100 for a point along the edge.
    pub percent: f64,
    /// The radius or distance there. A point left without one follows its neighbours.
    pub size: Option<Dim>,
}

impl SizeStation {
    /// A station on a vertex rather than at a point along the edge.
    pub fn is_vertex(&self) -> bool {
        self.percent == 0.0
    }
}

/// An edge of a faceted body, as the dialog shows it: the faces meeting it at its two
/// ends, the vertices there, and the polyline between them.
#[derive(Clone, Debug)]
pub struct EdgeEnds {
    pub ends: [(FaceId, Vec3); 2],
    /// From the first end to the second.
    pub polyline: Vec<Vec3>,
}

impl EdgeEnds {
    /// The point `percent` along the edge from the end at face `from` (by length along
    /// the polyline), or `None` when neither end is at that face.
    pub fn point(&self, from: FaceId, percent: f64) -> Option<Vec3> {
        let pts: Vec<Vec3> = if from == self.ends[0].0 {
            self.polyline.clone()
        } else if from == self.ends[1].0 {
            self.polyline.iter().rev().copied().collect()
        } else {
            return None;
        };
        let lens: Vec<f64> = pts.windows(2).map(|w| (w[1] - w[0]).length()).collect();
        let mut left = lens.iter().sum::<f64>() * (percent / 100.0).clamp(0.0, 1.0);
        for (w, l) in pts.windows(2).zip(&lens) {
            if left <= *l || *l == 0.0 && left == 0.0 {
                let t = if *l > 0.0 { left / l } else { 0.0 };
                return Some(w[0] + (w[1] - w[0]) * t);
            }
            left -= l;
        }
        pts.last().copied()
    }
}

/// Why variable size cannot be used on an edge with no end vertices.
pub const CLOSED_EDGE: &str =
    "variable size is not supported yet on edges with no end vertices (a closed edge, such as a hole's rim)";

/// The ends of `edge` on the faceted body `body`, or why it has none to set sizes at.
pub fn edge_ends(body: &Solid, edge: EdgeRef) -> Result<EdgeEnds, String> {
    edge_ends_in(&body.model_edges(), edge)
}

/// [`edge_ends`] from a body's model edges ([`Solid::model_edges`]), already found.
pub fn edge_ends_in(all: &[anvil_kernel::ModelEdge], edge: EdgeRef) -> Result<EdgeEnds, String> {
    let close = |a: Vec3, b: Vec3| (a - b).length() < 1e-6;
    let mut segs: Vec<[Vec3; 2]> = all.iter().filter(|m| m.faces == edge).map(|m| m.seg).collect();
    if segs.is_empty() {
        return Err("the edge no longer exists".into());
    }
    // Chain the segments, starting from an end that no other segment shares.
    let degree = |p: Vec3, segs: &[[Vec3; 2]]| segs.iter().flatten().filter(|q| close(**q, p)).count();
    let Some(start) = segs.iter().flatten().copied().find(|p| degree(*p, &segs) == 1) else {
        return Err(CLOSED_EDGE.into());
    };
    let mut polyline = vec![start];
    while !segs.is_empty() {
        let last = polyline[polyline.len() - 1];
        let Some(k) = segs.iter().position(|s| close(s[0], last) || close(s[1], last)) else {
            return Err("the edge is in more than one piece; select each piece's own edge".into());
        };
        let s = segs.remove(k);
        polyline.push(if close(s[0], last) { s[1] } else { s[0] });
    }
    // The faces meeting the edge at each end, other than its own two.
    let faces_at = |p: Vec3| -> Vec<FaceId> {
        let mut out: Vec<FaceId> = all
            .iter()
            .filter(|m| m.faces != edge && (close(m.seg[0], p) || close(m.seg[1], p)))
            .flat_map(|m| [m.faces.a, m.faces.b])
            .filter(|f| *f != edge.a && *f != edge.b)
            .collect();
        out.sort();
        out.dedup();
        out
    };
    let (p0, p1) = (polyline[0], polyline[polyline.len() - 1]);
    let (f0, f1) = (faces_at(p0), faces_at(p1));
    // A face at one end only names that end.
    let pick = |mine: &[FaceId], other: &[FaceId]| mine.iter().copied().find(|f| !other.contains(f));
    match (pick(&f0, &f1), pick(&f1, &f0)) {
        (Some(a), Some(b)) => Ok(EdgeEnds { ends: [(a, p0), (b, p1)], polyline }),
        _ => Err("the edge's two ends meet the same faces, so its vertices cannot be named; \
                  variable size is not supported on it"
            .into()),
    }
}

/// Lays out the stations for `edges` on the body before the feature: each edge's two
/// vertices at `size` (a vertex shared by two of the edges once), and `points` unassigned
/// points spread evenly along each edge. Stations already set for an edge that is still
/// selected are kept.
pub fn lay_out(
    body: &Solid,
    edges: &[EdgeRef],
    old: &[SizeStation],
    size: &Dim,
    points: usize,
) -> Result<Vec<SizeStation>, String> {
    let all = body.model_edges();
    let mut out: Vec<SizeStation> = Vec::new();
    let mut vertices: Vec<Vec3> = Vec::new();
    for e in edges {
        let ends = edge_ends_in(&all, *e)?;
        let kept: Vec<&SizeStation> = old.iter().filter(|s| s.edge == *e).collect();
        for (face, p) in ends.ends {
            if vertices.iter().any(|v| (*v - p).length() < 1e-6) {
                continue;
            }
            vertices.push(p);
            let st = kept
                .iter()
                .find(|s| s.is_vertex() && s.from == face)
                .map(|s| (*s).clone())
                .unwrap_or(SizeStation { edge: *e, from: face, percent: 0.0, size: Some(size.clone()) });
            out.push(st);
        }
        let had: Vec<SizeStation> = kept.iter().filter(|s| !s.is_vertex()).map(|s| (*s).clone()).collect();
        if !kept.is_empty() {
            out.extend(had);
        } else {
            out.extend(points_along(*e, ends.ends[0].0, points));
        }
    }
    Ok(out)
}

/// `n` unassigned points spread evenly along `edge`, measured from the end at `from`.
pub fn points_along(edge: EdgeRef, from: FaceId, n: usize) -> Vec<SizeStation> {
    (1..=n)
        .map(|k| SizeStation { edge, from, percent: 100.0 * k as f64 / (n + 1) as f64, size: None })
        .collect()
}

/// Replaces `edge`'s points with `n` unassigned ones spread evenly along it, measured from
/// `from`.
pub fn set_points(stations: &mut Vec<SizeStation>, edge: EdgeRef, from: FaceId, n: usize) {
    let at = stations.iter().rposition(|s| s.edge == edge).map_or(stations.len(), |k| k + 1);
    let fresh = points_along(edge, from, n);
    let before = stations[..at].iter().filter(|s| s.edge == edge && !s.is_vertex()).count();
    stations.retain(|s| s.edge != edge || s.is_vertex());
    let at = at - before;
    stations.splice(at..at, fresh);
}

/// What is wrong with the station at `k`, in plain words, if anything: its size must be
/// a positive number (or left blank on a point), and a point must lie strictly between the
/// vertices, at a percentage no other point on its edge has. `size` is the station's size
/// worked out, when it has one.
pub fn entry_problem(stations: &[SizeStation], k: usize, size: Option<f64>) -> Option<String> {
    let st = stations.get(k)?;
    if st.is_vertex() && st.size.is_none() {
        return Some("A vertex needs a size.".into());
    }
    if size.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
        return Some("The size must be more than 0 mm.".into());
    }
    if st.is_vertex() {
        return None;
    }
    if !(st.percent > 0.0 && st.percent < 100.0) {
        return Some("A point must lie between the vertices: more than 0 % and less than 100 %.".into());
    }
    // Another point on the edge at the same place, measured from either end.
    let same = stations.iter().enumerate().any(|(j, o)| {
        j != k && o.edge == st.edge && !o.is_vertex() && {
            let theirs = if o.from == st.from { o.percent } else { 100.0 - o.percent };
            (theirs - st.percent).abs() < 1e-9
        }
    });
    same.then(|| "Another point on this edge is already at this percentage.".into())
}

/// Checks that every station's edge and end face are still on the exact bodies, each edge
/// once, with end vertices: the reason when one is not.
pub fn lost_station(bodies: &[brep::Solid], law: &VariableLaw) -> Option<String> {
    for st in &law.stations {
        if let Err(e) = locate(bodies, st) {
            return Some(e);
        }
    }
    None
}

/// The exact edge a station lies on, and its fraction from that edge's start vertex.
fn locate(bodies: &[brep::Solid], st: &SizeAt) -> Result<(usize, brep::EdgeId, f64), String> {
    let pieces = find_edges(bodies, &st.edge);
    let &[(b, id)] = &pieces[..] else {
        return Err(if pieces.is_empty() {
            "an edge given a variable size no longer exists".into()
        } else {
            "an edge given a variable size is now in more than one piece".into()
        });
    };
    let solid = &bodies[b];
    let edge = solid.edge(id).ok_or("an edge given a variable size no longer exists")?;
    if edge.start == edge.end {
        return Err(CLOSED_EDGE.into());
    }
    let at_face = |p: glam::DVec3| {
        solid
            .faces
            .iter()
            .enumerate()
            .any(|(f, face)| face_id(face) == st.from && brep::boolean::face_contains(solid, f, p))
    };
    let (s, e) = (edge.curve.eval(edge.t0), edge.curve.eval(edge.t1));
    match (at_face(s), at_face(e)) {
        (true, false) => Ok((b, id, st.fraction)),
        (false, true) => Ok((b, id, 1.0 - st.fraction)),
        (false, false) => Err("the face that names a variable size's vertex no longer meets its edge".into()),
        (true, true) => {
            Err("the face that names a variable size's vertex meets both ends of its edge".into())
        }
    }
}

/// The exact kernel's law for the run `run` of body `b`: the stations on its edges.
pub(crate) fn run_law(
    bodies: &[brep::Solid],
    b: usize,
    run: &[brep::EdgeId],
    law: &VariableLaw,
) -> Result<brep::size_law::SizeLaw, BlendRefusal> {
    let mut stations = Vec::new();
    for st in &law.stations {
        let (sb, id, at) = locate(bodies, st)?;
        if sb == b && run.contains(&id) {
            stations.push(brep::size_law::Station { edge: id, at, size: st.size, other: None });
        }
    }
    if stations.is_empty() {
        return Err(
            "a variable blend has no sizes on one of its runs of edges; set a size at one of its vertices"
                .into(),
        );
    }
    let transition =
        if law.smooth { brep::size_law::Transition::Smooth } else { brep::size_law::Transition::Straight };
    Ok(brep::size_law::SizeLaw { stations, transition })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(percent: f64, size: Option<f64>) -> SizeStation {
        let f = |i| FaceId { feature: 1, index: i };
        SizeStation { edge: EdgeRef::new(f(2), f(3)), from: f(0), percent, size: size.map(Dim::Value) }
    }

    #[test]
    fn entries_are_checked() {
        let list =
            vec![station(0.0, Some(1.0)), station(25.0, None), station(50.0, Some(2.0)), station(50.0, None)];
        assert_eq!(entry_problem(&list, 0, Some(1.0)), None);
        assert_eq!(entry_problem(&list, 1, None), None);
        assert!(entry_problem(&list, 0, Some(-1.0)).is_some());
        assert!(entry_problem(&list, 0, Some(0.0)).is_some());
        assert!(entry_problem(&list, 2, Some(2.0)).is_some_and(|m| m.contains("already")));
        let mut out = list.clone();
        out[1].percent = 100.0;
        assert!(entry_problem(&out, 1, None).is_some_and(|m| m.contains("between")));
        out[0].size = None;
        assert!(entry_problem(&out, 0, None).is_some_and(|m| m.contains("needs")));
    }

    #[test]
    fn points_are_spread_and_replaced() {
        let s = station(0.0, Some(1.0));
        let mut list = vec![s.clone()];
        list.extend(points_along(s.edge, s.from, 3));
        assert_eq!(list.iter().map(|s| s.percent).collect::<Vec<_>>(), vec![0.0, 25.0, 50.0, 75.0]);
        set_points(&mut list, s.edge, s.from, 1);
        assert_eq!(list.iter().map(|s| s.percent).collect::<Vec<_>>(), vec![0.0, 50.0]);
        assert!(list[1].size.is_none());
    }

    use crate::document::*;
    use anvil_kernel::v2;
    use std::f64::consts::PI;

    /// A 10 mm cube, one of its edges, and the body before the fillet. (Any of its edges
    /// gives the same closed forms.)
    fn cube() -> (Document, EdgeRef, Solid) {
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Top);
        sf.sketch.add_rectangle(v2(0.0, 0.0), v2(10.0, 10.0));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            end: EndCondition::Blind,
            depth: Dim::Value(10.0),
            reverse: false,
            op: BodyOp::Boss,
            ..Default::default()
        }));
        let body = doc.rebuild().body;
        let corner = |p: Vec3| (p.x - 10.0).abs() < 1e-9 && (p.y - 10.0).abs() < 1e-9;
        let e =
            body.model_edges().into_iter().find(|m| m.seg.iter().all(|p| corner(*p))).expect("edge").faces;
        (doc, e, body)
    }

    /// Fillets the cube's edge with the radius growing from 1 at one end to 2 at the other
    /// (brep-bench's `fillet/variable-radius-edge`), with a blank point half way.
    fn growing(doc: &mut Document, e: EdgeRef, body: &Solid) -> u32 {
        let ends = edge_ends(body, e).expect("ends");
        let mut stations = lay_out(body, &[e], &[], &Dim::Value(1.0), 1).expect("lay out");
        for s in stations.iter_mut().filter(|s| s.is_vertex()) {
            let far = s.from == ends.ends[1].0;
            s.size = Some(Dim::Value(if far { 2.0 } else { 1.0 }));
        }
        assert_eq!(stations.len(), 3);
        assert_eq!(stations[2].size, None);
        doc.add_feature(FeatureKind::Fillet(FilletFeature {
            edges: vec![e],
            radius: Dim::Value(1.0),
            profile: FilletProfile::Circular,
            tangent_propagation: false,
            variable: Some(VariableSize { stations, smooth: false }),
        }))
    }

    fn volume(st: &crate::BuildState) -> f64 {
        let fine = brep::tess::TessParams { chord: 1e-4, max_angle: 0.01 };
        st.exact
            .as_ref()
            .expect("exact")
            .iter()
            .map(|b| brep::mass::properties(&brep::tess::tessellate(b, &fine).expect("tess")).volume)
            .sum()
    }

    #[test]
    fn variable_fillet_rebuilds_saves_and_reopens() {
        let (mut doc, e, body) = cube();
        let id = growing(&mut doc, e, &body);
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert!(st.exact_features.contains(&id));
        let want = 1000.0 - 70.0 / 3.0 * (1.0 - PI / 4.0);
        let v = volume(&st);
        assert!((v - want).abs() / want < 1e-6, "{v} vs {want}");
        // Saved and opened again: the same feature, the blank point still blank (not 0),
        // and the same part.
        let json = doc.to_json().expect("save");
        assert!(json.contains("\"size\": null"), "{json}");
        let mut back = Document::from_json(&json).expect("open");
        assert_eq!(back, doc);
        let v2 = volume(&back.rebuild());
        assert!((v2 - v).abs() < 1e-9, "{v2} vs {v}");
    }

    #[test]
    fn older_files_load_unchanged() {
        // A part saved by v0.1.0, before variable sizes: its fillet and chamfer load with
        // one size, and saving writes nothing new for them.
        let old = include_str!("../tests/fixtures/v0.1.0/prismatic.anvprt");
        let doc = Document::from_json(old).expect("open");
        let blends: Vec<bool> = doc
            .features
            .iter()
            .filter_map(|f| match &f.kind {
                FeatureKind::Fillet(f) => Some(f.variable.is_none()),
                FeatureKind::Chamfer(c) => Some(c.variable.is_none()),
                _ => None,
            })
            .collect();
        assert_eq!(blends, vec![true, true]);
        assert!(!doc.to_json().expect("save").contains("\"variable\""));
    }

    #[test]
    fn a_lost_vertex_is_a_feature_error() {
        let (mut doc, e, body) = cube();
        let id = growing(&mut doc, e, &body);
        // Name the vertex by a face that does not meet the edge.
        if let Some(FeatureKind::Fillet(f)) = doc.feature_mut(id).map(|f| &mut f.kind) {
            let v = f.variable.as_mut().expect("variable");
            v.stations[0].from = FaceId { feature: 99, index: 0 };
        }
        let st = doc.rebuild();
        let err = st.errors.get(&id).expect("an error");
        assert!(format!("{err:?}").contains("no longer meets"), "{err:?}");
    }

    #[test]
    fn negative_sizes_and_angle_chamfers_are_refused() {
        let (mut doc, e, body) = cube();
        let id = growing(&mut doc, e, &body);
        if let Some(FeatureKind::Fillet(f)) = doc.feature_mut(id).map(|f| &mut f.kind) {
            f.variable.as_mut().expect("variable").stations[0].size = Some(Dim::Value(-1.0));
        }
        assert!(doc.rebuild().errors.contains_key(&id));

        let (mut doc, e, body) = cube();
        let stations = lay_out(&body, &[e], &[], &Dim::Value(1.0), 0).expect("lay out");
        let id = doc.add_feature(FeatureKind::Chamfer(ChamferFeature {
            edges: vec![e],
            distance: Dim::Value(1.0),
            kind: ChamferKind::AngleDistance { angle: Dim::Value(45.0), flip: false },
            tangent_propagation: false,
            variable: Some(VariableSize { stations, smooth: false }),
        }));
        let err = doc.rebuild().errors.get(&id).cloned().expect("an error");
        assert!(format!("{err:?}").contains("angle-and-distance"), "{err:?}");
    }

    #[test]
    fn variable_chamfer_on_a_cube_edge() {
        // Equal distance growing from 1 to 3 along the edge: the bevel removes d^2 / 2 at
        // each section, 1000 - (1/2) * integral of (1 + s/5)^2 = 1000 - 130/6. Two
        // stations, so smooth is straight here.
        let (mut doc, e, body) = cube();
        let ends = edge_ends(&body, e).expect("ends");
        let mut stations = lay_out(&body, &[e], &[], &Dim::Value(1.0), 0).expect("lay out");
        for s in &mut stations {
            let far = s.from == ends.ends[1].0;
            s.size = Some(Dim::Value(if far { 3.0 } else { 1.0 }));
        }
        let id = doc.add_feature(FeatureKind::Chamfer(ChamferFeature {
            edges: vec![e],
            distance: Dim::Value(1.0),
            kind: ChamferKind::EqualDistance,
            tangent_propagation: false,
            variable: Some(VariableSize { stations, smooth: true }),
        }));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert!(st.exact_features.contains(&id));
        let want = 1000.0 - 130.0 / 6.0;
        let v = volume(&st);
        assert!((v - want).abs() / want < 1e-6, "{v} vs {want}");
    }
}
