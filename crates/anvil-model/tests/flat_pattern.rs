//! Issue #92: the sheet-metal flat pattern, checked against closed-form developed lengths
//! (`docs/re/sheet-metal.md`, "Testable statements (flat pattern)").

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use anvil_kernel::{v2, EdgeRef, Vec3};
use anvil_model::flat_pattern::{FlatCurve, FlatPattern};
use anvil_model::*;
use std::f64::consts::PI;

/// The plate: x from 0 to LEN, y from 0 to W, z from 0 to t.
const LEN: f64 = 100.0;
const W: f64 = 40.0;

fn sheet_doc(t: f64, r: f64, k: f64) -> Document {
    let mut doc = Document::new();
    doc.sheet_metal =
        Some(SheetMetal { thickness: Dim::Value(t), bend_radius: Dim::Value(r), k_factor: Dim::Value(k) });
    doc
}

fn plate(t: f64, r: f64, k: f64) -> Document {
    let mut doc = sheet_doc(t, r, k);
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch.add_rectangle(v2(0.0, 0.0), v2(LEN, W));
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    doc.add_feature(FeatureKind::BaseFlange(BaseFlangeFeature::new(sk)));
    doc
}

fn built(doc: &mut Document) -> BuildState {
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    st
}

fn flat(doc: &mut Document) -> FlatPattern {
    let st = built(doc);
    doc.flat_pattern(&st).unwrap_or_else(|e| panic!("{e:?}"))
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

/// The top edge at the plate's +x end.
fn end_edge(doc: &mut Document, t: f64) -> EdgeRef {
    let st = built(doc);
    let p = Vec3 { x: LEN, y: 0.5 * W, z: t };
    st.body
        .model_edges()
        .iter()
        .find(|e| ((e.seg[0] + e.seg[1]) * 0.5 - p).length() < 1e-6)
        .map(|e| e.faces)
        .unwrap_or_else(|| panic!("no edge at {p:?}"))
}

fn flange(doc: &mut Document, t: f64, position: FlangePosition, length: f64, reverse: bool) -> u32 {
    let edge = end_edge(doc, t);
    doc.add_feature(FeatureKind::Flange(FlangeFeature {
        edge: Some(edge),
        length: Dim::Value(length),
        angle: Dim::Value(90.0),
        position,
        reverse,
        ..Default::default()
    }))
}

fn hem(doc: &mut Document, t: f64, kind: HemKind, position: HemPosition) -> u32 {
    let edge = end_edge(doc, t);
    doc.add_feature(FeatureKind::Hem(HemFeature { edge: Some(edge), kind, position, ..Default::default() }))
}

fn lines(fp: &FlatPattern) -> usize {
    fp.outline.iter().filter(|c| matches!(c, FlatCurve::Line { .. })).count()
}

/// The flat pattern is a LEN' x W rectangle starting at x = x0.
fn rectangle(fp: &FlatPattern, x0: f64, len: f64) {
    assert!(near(fp.min.x, x0) && near(fp.max.x, x0 + len), "x {} .. {} vs {x0} + {len}", fp.min.x, fp.max.x);
    assert!(near(fp.min.y, 0.0) && near(fp.max.y, W), "y {} .. {}", fp.min.y, fp.max.y);
    assert!(near(fp.area, len * W), "area {} vs {}", fp.area, len * W);
    assert_eq!(lines(fp), 4, "{:?}", fp.outline);
}

const SHEETS: [(f64, f64, f64); 4] = [(2.0, 2.0, 0.5), (1.5, 3.0, 0.33), (3.0, 1.0, 0.45), (0.8, 0.5, 0.25)];

#[test]
fn plate_is_its_outline() {
    let mut doc = plate(2.0, 2.0, 0.5);
    let fp = flat(&mut doc);
    rectangle(&fp, 0.0, LEN);
    assert!(fp.bends.is_empty());
    // The flat pattern lies on the plate's top face, z = t.
    assert!(near(fp.to_world.origin.z, 2.0) && near(fp.to_world.z.z, 1.0), "{:?}", fp.to_world);
}

#[test]
fn flange_at_the_edge_adds_its_bend_allowance() {
    for (t, r, k) in SHEETS {
        let mut doc = plate(t, r, k);
        flange(&mut doc, t, FlangePosition::BendAtEdge, 20.0, false);
        let fp = flat(&mut doc);
        let ba = 0.5 * PI * (r + k * t);
        let s = 20.0 - (r + t);
        rectangle(&fp, 0.0, LEN + ba + s);
        let [b] = fp.bends.as_slice() else { panic!("{:?}", fp.bends) };
        assert!(b.up && near(b.angle, 90.0) && near(b.radius, r) && near(b.allowance, ba), "{b:?}");
        assert!(near(b.a.x, LEN + 0.5 * ba) && near(b.b.x, LEN + 0.5 * ba), "{b:?}");
        assert!(near((b.a.y - b.b.y).abs(), W), "{b:?}");
        assert_eq!(b.feature, "Flange1");
    }
}

#[test]
fn flange_outside_on_the_edge_trims_the_sheet_first() {
    for (t, r, k) in SHEETS {
        let mut doc = plate(t, r, k);
        flange(&mut doc, t, FlangePosition::OutsideOnEdge, 20.0, true);
        let fp = flat(&mut doc);
        let ba = 0.5 * PI * (r + k * t);
        rectangle(&fp, 0.0, LEN - (r + t) + ba + 20.0 - (r + t));
        // Reversed, the flange turns away from the fixed side.
        assert!(!fp.bends[0].up);
    }
}

#[test]
fn flanges_on_both_ends_and_a_hem_on_a_flange() {
    let (t, r, k) = (2.0, 2.0, 0.4);
    let mut doc = plate(t, r, k);
    flange(&mut doc, t, FlangePosition::BendAtEdge, 20.0, false);
    // The flange's top end edge: at x = LEN + r + t/2, z = 20.
    let st = built(&mut doc);
    let p = Vec3 { x: LEN + r + 0.5 * t, y: 0.5 * W, z: 20.0 };
    let end = st
        .body
        .model_edges()
        .iter()
        .find(|e| ((e.seg[0] + e.seg[1]) * 0.5 - p).length() < 1e-6)
        .map(|e| e.faces);
    // The flange's end face is t wide; take its edge on the inside face.
    let p = Vec3 { x: LEN + r, y: 0.5 * W, z: 20.0 };
    let inside = st
        .body
        .model_edges()
        .iter()
        .find(|e| ((e.seg[0] + e.seg[1]) * 0.5 - p).length() < 1e-6)
        .map(|e| e.faces)
        .or(end)
        .expect("the flange's end edge");
    doc.add_feature(FeatureKind::Hem(HemFeature {
        edge: Some(inside),
        kind: HemKind::Closed,
        position: HemPosition::BendAtEdge,
        ..Default::default()
    }));
    let fp = flat(&mut doc);
    let ba = 0.5 * PI * (r + k * t);
    let hem_ba = PI * k * t;
    // The hem's straight part is 10 - t past its fold.
    rectangle(&fp, 0.0, LEN + ba + (20.0 - r - t) + hem_ba + 10.0 - t);
    assert_eq!(fp.bends.len(), 2);
    assert!(near(fp.bends[1].allowance, hem_ba) && near(fp.bends[1].radius, 0.0));
}

#[test]
fn open_profile_lies_flat_along_its_lines() {
    for (t, r, k) in SHEETS {
        let mut doc = sheet_doc(t, r, k);
        let mut sf = SketchFeature::new(PlaneRef::Front);
        let s = &mut sf.sketch;
        let (p, q, e) = (s.add_point(v2(0.0, 40.0)), s.add_point(v2(0.0, 0.0)), s.add_point(v2(60.0, 0.0)));
        s.add_line(p, q);
        s.add_line(q, e);
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        let mut bf = BaseFlangeFeature::new(sk);
        bf.depth = Dim::Value(W);
        doc.add_feature(FeatureKind::BaseFlange(bf));
        let fp = flat(&mut doc);
        // The sketch lines are the outside faces: each straight part is its line less
        // r + t, and the bend takes BA.
        let len = 40.0 + 60.0 - 2.0 * (r + t) + 0.5 * PI * (r + k * t);
        rectangle(&fp, 0.0, len);
        let [b] = fp.bends.as_slice() else { panic!("{:?}", fp.bends) };
        assert!(near(b.radius, r) && near(b.angle, 90.0), "{b:?}");
    }
}

#[test]
fn hems_take_their_developed_lengths() {
    let (t, r, k) = (2.0, 2.0, 0.5);
    // Closed, at the edge: pi K T and a straight part of 10 - T.
    let mut doc = plate(t, r, k);
    hem(&mut doc, t, HemKind::Closed, HemPosition::BendAtEdge);
    let fp = flat(&mut doc);
    rectangle(&fp, 0.0, LEN + PI * k * t + 10.0 - t);
    // Open with a 2 mm gap: inside radius 1, straight part 10 - (1 + T).
    let mut doc = plate(t, r, k);
    doc.material = Material::library().into_iter().find(|m| m.name == "1060 Alloy");
    hem(&mut doc, t, HemKind::Open, HemPosition::BendAtEdge);
    let fp = flat(&mut doc);
    rectangle(&fp, 0.0, LEN + PI * (1.0 + k * t) + 10.0 - 1.0 - t);
    // Rolled through 180 degrees: just its bend.
    let mut doc = plate(t, r, k);
    let h = hem(&mut doc, t, HemKind::Rolled, HemPosition::BendAtEdge);
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.angle = Dim::Value(180.0);
    }
    let fp = flat(&mut doc);
    rectangle(&fp, 0.0, LEN + PI * (r + k * t));
    // Teardrop at 270 degrees, fold outside on the edge: the run drops r straight down,
    // inside and outside alike, so the neutral run is r long.
    let mut doc = plate(t, r, k);
    let h = hem(&mut doc, t, HemKind::Teardrop, HemPosition::OutsideOnEdge);
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.angle = Dim::Value(270.0);
    }
    let fp = flat(&mut doc);
    rectangle(&fp, 0.0, LEN - (r + t) + 1.5 * PI * (r + k * t) + r);
}

/// A circle on `plane` at sketch point `at`, cut through everything.
fn cut_hole(doc: &mut Document, plane: PlaneRef, at: glam::DVec2, radius: f64) -> u32 {
    let mut sf = SketchFeature::new(plane);
    let c = sf.sketch.add_point(v2(at.x, at.y));
    sf.sketch.add_circle(c, radius);
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
        sketch: sk,
        end: EndCondition::ThroughAllBoth,
        depth: Dim::Value(10.0),
        op: BodyOp::Cut,
        ..Default::default()
    }))
}

#[test]
fn holes_in_the_plate_and_in_a_flange_go_flat_with_it() {
    let (t, r, k) = (2.0, 2.0, 0.5);
    let mut doc = sheet_doc(t, r, k);
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch.add_rectangle(v2(0.0, 0.0), v2(LEN, W));
    let c = sf.sketch.add_point(v2(30.0, 20.0));
    sf.sketch.add_circle(c, 5.0);
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    doc.add_feature(FeatureKind::BaseFlange(BaseFlangeFeature::new(sk)));
    flange(&mut doc, t, FlangePosition::BendAtEdge, 30.0, false);
    let ba = 0.5 * PI * (r + k * t);
    let fp = flat(&mut doc);
    let circles: Vec<_> = fp.outline.iter().filter(|c| matches!(c, FlatCurve::Circle { .. })).collect();
    assert_eq!(circles, vec![&FlatCurve::Circle { center: glam::DVec2::new(30.0, 20.0), radius: 5.0 }]);

    // A hole through the flange at height z: its straight part starts where the bend
    // ends, t + r above the plate's underside, so flat it is z - (t + r) past the bend.
    let z = 15.0;
    // The Right plane's sketch x is world -z, its y world y.
    cut_hole(&mut doc, PlaneRef::Right, glam::DVec2::new(-z, 20.0), 3.0);
    let fp = flat(&mut doc);
    let s = 30.0 - (r + t);
    assert!(near(fp.area, (LEN + ba + s) * W - PI * 25.0 - PI * 9.0), "{}", fp.area);
    let hole = fp
        .outline
        .iter()
        .find_map(|c| match c {
            FlatCurve::Circle { center, radius } if near(*radius, 3.0) => Some(*center),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{:?}", fp.outline));
    assert!(near(hole.x, LEN + ba + (z - t - r)) && near(hole.y, 20.0), "{hole:?}");
}

#[test]
fn a_cut_into_a_bend_is_refused_in_plain_words() {
    let (t, r, k) = (2.0, 2.0, 0.5);
    let mut doc = plate(t, r, k);
    flange(&mut doc, t, FlangePosition::BendAtEdge, 30.0, false);
    // Down through the bend only, which lies over x = LEN .. LEN + r + t.
    cut_hole(&mut doc, PlaneRef::Front, glam::DVec2::new(LEN + 1.0, 20.0), 0.8);
    let st = built(&mut doc);
    let e = doc.flat_pattern(&st).expect_err("refused");
    let text = format!("{e:?}");
    assert!(text.contains("cuts into the bend of Flange1"), "{text}");
}

#[test]
fn bend_table_lists_each_bend() {
    let (t, r, k) = (2.0, 2.0, 0.5);
    let mut doc = plate(t, r, k);
    flange(&mut doc, t, FlangePosition::BendAtEdge, 20.0, false);
    let fp = flat(&mut doc);
    let csv = fp.bend_table_csv();
    let rows: Vec<&str> = csv.lines().collect();
    assert_eq!(rows[0], "Tag,Direction,Angle (deg),Inside radius (mm),K-factor,Bend allowance (mm),Feature");
    assert_eq!(rows[1], "B1,UP,90,2,0.5,4.7124,Flange1");
    assert_eq!(rows.len(), 2);
}

#[test]
fn no_flat_pattern_without_a_base_flange() {
    let mut doc = Document::new();
    let st = doc.rebuild();
    let text = format!("{:?}", doc.flat_pattern(&st).expect_err("none"));
    assert!(text.contains("no sheet metal"), "{text}");
}
