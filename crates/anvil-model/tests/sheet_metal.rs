//! Issue #91: sheet-metal parameters, Base Flange, Flange and Hem, checked against closed-form
//! volumes, bend radii and positions (`docs/re/sheet-metal.md`, "Testable statements").

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use anvil_kernel::{v2, EdgeRef, Vec3};
use anvil_model::dfm::{self, Process, Severity};
use anvil_model::*;
use std::f64::consts::PI;

const T: f64 = 2.0;
const R: f64 = 2.0;
/// The plate's size: x from 0 to 100, y from 0 to 40, z from 0 to T.
const LEN: f64 = 100.0;
const W: f64 = 40.0;

fn sheet_doc() -> Document {
    let mut doc = Document::new();
    doc.sheet_metal = Some(SheetMetal::default());
    doc.material = Material::library().into_iter().find(|m| m.name == "ASTM A36 Steel");
    doc
}

/// A flat plate base flange from a closed LEN x W rectangle on the Front plane.
fn plate() -> (Document, u32) {
    let mut doc = sheet_doc();
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch.add_rectangle(v2(0.0, 0.0), v2(LEN, W));
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    let bf = doc.add_feature(FeatureKind::BaseFlange(BaseFlangeFeature::new(sk)));
    (doc, bf)
}

fn built(doc: &mut Document) -> BuildState {
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    st
}

/// Total exact volume.
fn volume(st: &BuildState) -> f64 {
    let exact = st.exact.as_ref().unwrap_or_else(|| panic!("not exact: {:?}", st.faceted_from));
    exact.iter().map(|b| anvil_brep::mass::exact_properties(b).expect("mass").volume).sum()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

/// The model edge whose midpoint is `p`.
fn edge_at(st: &BuildState, p: Vec3) -> EdgeRef {
    st.body
        .model_edges()
        .iter()
        .find(|e| ((e.seg[0] + e.seg[1]) * 0.5 - p).length() < 1e-6)
        .map(|e| e.faces)
        .unwrap_or_else(|| panic!("no edge at {p:?}"))
}

/// The plate's top edge at its +x end.
fn end_edge(doc: &mut Document) -> EdgeRef {
    let st = built(doc);
    edge_at(&st, Vec3 { x: LEN, y: 0.5 * W, z: T })
}

/// Radii of the exact cylinders on the part, sorted.
fn cylinders(st: &BuildState) -> Vec<f64> {
    let mut r: Vec<f64> = st
        .exact
        .as_ref()
        .unwrap()
        .iter()
        .flat_map(|b| b.faces.iter())
        .filter_map(|f| match f.surface {
            anvil_brep::Surface::Cylinder { radius, .. } => Some(radius),
            _ => None,
        })
        .collect();
    r.sort_by(f64::total_cmp);
    r.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    r
}

fn sheet_check(doc: &Document, st: &BuildState) -> dfm::DfmReport {
    dfm::check(&st.body, doc.material.as_ref(), Process::SheetMetal)
}

fn clean(r: &dfm::DfmReport) {
    assert_eq!(r.count(Severity::Error) + r.count(Severity::Warning), 0, "{:#?}", r.findings);
    assert!((r.thickness.expect("one thickness") - T).abs() < 0.05, "{r:?}");
}

#[test]
fn plate_from_a_closed_outline() {
    let (mut doc, bf) = plate();
    let st = built(&mut doc);
    assert!(near(volume(&st), LEN * W * T));
    let b = st.body.bounds();
    assert!(near(b.min.z, 0.0) && near(b.max.z, T), "{b:?}");
    assert_eq!(doc.feature(bf).unwrap().name, "Base Flange1");
    // Flipped, the plate lies below the sketch plane.
    if let Some(FeatureKind::BaseFlange(f)) = doc.feature_mut(bf).map(|f| &mut f.kind) {
        f.flip_side = true;
    }
    let st = built(&mut doc);
    let b = st.body.bounds();
    assert!(near(b.min.z, -T) && near(b.max.z, 0.0), "{b:?}");
    clean(&sheet_check(&doc, &st));
}

/// An L profile, legs a = 40 and b = 60 along the sketch lines, sheet inside the L.
fn angle_bracket(depth: f64) -> (Document, u32) {
    let mut doc = sheet_doc();
    let mut sf = SketchFeature::new(PlaneRef::Front);
    let s = &mut sf.sketch;
    let (p, q, r) = (s.add_point(v2(0.0, 40.0)), s.add_point(v2(0.0, 0.0)), s.add_point(v2(60.0, 0.0)));
    s.add_line(p, q);
    s.add_line(q, r);
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    let mut f = BaseFlangeFeature::new(sk);
    f.depth = Dim::Value(depth);
    let bf = doc.add_feature(FeatureKind::BaseFlange(f));
    (doc, bf)
}

#[test]
fn bent_profile_from_open_lines() {
    let (mut doc, _) = angle_bracket(30.0);
    let st = built(&mut doc);
    let area = T * (40.0 + 60.0 - 2.0 * (R + T)) + 0.25 * PI * ((R + T).powi(2) - R * R);
    assert!(near(volume(&st), 30.0 * area), "{} vs {}", volume(&st), 30.0 * area);
    assert_eq!(cylinders(&st), vec![R, R + T]);
    // The sketch lines are the outside faces.
    let b = st.body.bounds();
    assert!(near(b.min.x, 0.0) && near(b.max.x, 60.0) && near(b.max.y, 40.0) && near(b.max.z, 30.0), "{b:?}");
    let r = sheet_check(&doc, &st);
    clean(&r);
    assert_eq!(r.bends, 1);
}

#[test]
fn bends_tighter_than_the_material_allows_fail_in_plain_words() {
    let (mut doc, bf) = angle_bracket(30.0);
    // 6061 wants 2.5 x thickness, 5 mm.
    doc.material = Material::library().into_iter().find(|m| m.name == "6061 Alloy");
    let st = doc.rebuild();
    let e = st.errors.get(&bf).expect("refused");
    let text = format!("{e:?}");
    assert!(text.contains("6061") && text.contains("at least 5 mm"), "{text}");
    // A 5 mm radius passes.
    doc.sheet_metal.as_mut().unwrap().bend_radius = Dim::Value(5.0);
    let st = built(&mut doc);
    assert_eq!(cylinders(&st), vec![5.0, 7.0]);
}

/// Adds a flange on the plate's +x top edge.
fn flange(doc: &mut Document, position: FlangePosition, angle: f64, length: f64) -> u32 {
    let edge = end_edge(doc);
    doc.add_feature(FeatureKind::Flange(FlangeFeature {
        edge: Some(edge),
        length: Dim::Value(length),
        angle: Dim::Value(angle),
        position,
        ..Default::default()
    }))
}

#[test]
fn square_flange_positions() {
    let plate_v = LEN * W * T;
    let bend = 0.25 * PI * ((R + T).powi(2) - R * R);
    // Length 20 from the outer virtual sharp: the straight run is 20 - (R + T).
    let run = 20.0 - (R + T);
    for (pos, trimmed, max_x) in [
        (FlangePosition::BendAtEdge, 0.0, LEN + R + T),
        (FlangePosition::OutsideOnEdge, R + T, LEN),
        (FlangePosition::InsideOnEdge, R, LEN + T),
    ] {
        let (mut doc, _) = plate();
        let fl = flange(&mut doc, pos, 90.0, 20.0);
        let st = built(&mut doc);
        let want = plate_v - W * T * trimmed + W * (bend + T * run);
        assert!(near(volume(&st), want), "{pos:?}: {} vs {want}", volume(&st));
        let b = st.body.bounds();
        assert!(near(b.max.x, max_x) && near(b.max.z, 20.0), "{pos:?}: {b:?}");
        assert_eq!(cylinders(&st), vec![R, R + T], "{pos:?}");
        assert_eq!(doc.feature(fl).unwrap().name, "Flange1");
        clean(&sheet_check(&doc, &st));
    }
}

#[test]
fn flange_at_an_angle_its_own_radius_and_inner_sharp() {
    let (mut doc, _) = plate();
    let fl = flange(&mut doc, FlangePosition::BendAtEdge, 60.0, 15.0);
    if let Some(FeatureKind::Flange(f)) = doc.feature_mut(fl).map(|f| &mut f.kind) {
        f.radius = Some(Dim::Value(3.0));
        f.length_from = LengthFrom::InnerSharp;
    }
    let st = built(&mut doc);
    let (a, r) = (PI / 3.0, 3.0);
    let run = 15.0 - r * (0.5 * a).tan();
    let want = LEN * W * T + W * (0.5 * a * ((r + T).powi(2) - r * r) + T * run);
    assert!(near(volume(&st), want), "{} vs {want}", volume(&st));
    assert_eq!(cylinders(&st), vec![r, r + T]);
    // The highest point is the end of the inside face.
    let top = T + r * (1.0 - a.cos()) + run * a.sin();
    assert!(near(st.body.bounds().max.z, top), "{} vs {top}", st.body.bounds().max.z);
}

#[test]
fn flange_too_short_for_its_bend_and_bad_angles() {
    let (mut doc, _) = plate();
    let fl = flange(&mut doc, FlangePosition::BendAtEdge, 90.0, 3.0);
    let text = format!("{:?}", doc.rebuild().errors.get(&fl).expect("refused"));
    assert!(text.contains("longer than 4 mm"), "{text}");
    for bad in [0.0, 180.0, 200.0] {
        if let Some(FeatureKind::Flange(f)) = doc.feature_mut(fl).map(|f| &mut f.kind) {
            f.angle = Dim::Value(bad);
            f.length = Dim::Value(20.0);
        }
        let text = format!("{:?}", doc.rebuild().errors.get(&fl).expect("refused"));
        assert!(text.contains("180 degrees"), "{bad}: {text}");
    }
}

#[test]
fn reversed_flange_turns_down() {
    let (mut doc, _) = plate();
    let fl = flange(&mut doc, FlangePosition::OutsideOnEdge, 90.0, 20.0);
    if let Some(FeatureKind::Flange(f)) = doc.feature_mut(fl).map(|f| &mut f.kind) {
        f.reverse = true;
    }
    let st = built(&mut doc);
    let b = st.body.bounds();
    assert!(near(b.min.z, T - 20.0) && near(b.max.z, T) && near(b.max.x, LEN), "{b:?}");
}

fn hem(doc: &mut Document, kind: HemKind, position: HemPosition) -> u32 {
    let edge = end_edge(doc);
    doc.add_feature(FeatureKind::Hem(HemFeature { edge: Some(edge), kind, position, ..Default::default() }))
}

#[test]
fn closed_and_open_hems() {
    // Closed, outside of the fold on the edge: trims T, then a half disc and a return
    // of 10 - T lying on the sheet.
    let (mut doc, _) = plate();
    let h = hem(&mut doc, HemKind::Closed, HemPosition::OutsideOnEdge);
    let st = built(&mut doc);
    let want = LEN * W * T - W * T * T + W * (0.5 * PI * T * T + T * (10.0 - T));
    assert!(near(volume(&st), want), "{} vs {want}", volume(&st));
    let b = st.body.bounds();
    assert!(near(b.max.x, LEN) && near(b.max.z, 2.0 * T), "{b:?}");
    assert_eq!(cylinders(&st), vec![T]);
    assert_eq!(doc.feature(h).unwrap().name, "Hem1");
    clean(&sheet_check(&doc, &st));

    // Open with a 2 mm gap: inside radius 1, the return's top 2 + T above the sheet.
    let (mut doc, _) = plate();
    let h = hem(&mut doc, HemKind::Open, HemPosition::BendAtEdge);
    doc.material = Material::library().into_iter().find(|m| m.name == "1060 Alloy");
    let st = built(&mut doc);
    let r = 1.0;
    let want = LEN * W * T + W * (0.5 * PI * ((r + T).powi(2) - r * r) + T * (10.0 - r - T));
    assert!(near(volume(&st), want), "{} vs {want}", volume(&st));
    let b = st.body.bounds();
    assert!(near(b.max.x, LEN + r + T) && near(b.max.z, T + 2.0 + T), "{b:?}");
    assert_eq!(cylinders(&st), vec![r, r + T]);
    // In steel the 1 mm fold is below the 2 mm minimum.
    doc.material = Material::library().into_iter().find(|m| m.name == "ASTM A36 Steel");
    assert!(doc.rebuild().errors.contains_key(&h));
}

#[test]
fn teardrop_and_rolled_hems() {
    let (mut doc, _) = plate();
    let h = hem(&mut doc, HemKind::Teardrop, HemPosition::OutsideOnEdge);
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.angle = Dim::Value(270.0);
    }
    let st = built(&mut doc);
    // Three quarters of an annulus and a T x R run down to the sheet, less the trim.
    let want = LEN * W * T - W * T * (R + T) + W * (0.75 * PI * ((R + T).powi(2) - R * R) + T * R);
    assert!(near(volume(&st), want), "{} vs {want}", volume(&st));
    assert!(near(st.body.bounds().max.z, T + 2.0 * R + T));
    assert_eq!(cylinders(&st), vec![R, R + T]);

    let (mut doc, _) = plate();
    let h = hem(&mut doc, HemKind::Rolled, HemPosition::BendAtEdge);
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.angle = Dim::Value(180.0);
    }
    let st = built(&mut doc);
    let want = LEN * W * T + W * 0.5 * PI * ((R + T).powi(2) - R * R);
    assert!(near(volume(&st), want), "{} vs {want}", volume(&st));

    // A teardrop that would come down past the plate's far end is refused.
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.kind = HemKind::Teardrop;
        x.angle = Dim::Value(181.0);
    }
    let text = format!("{:?}", doc.rebuild().errors.get(&h).expect("refused"));
    assert!(text.contains("land beyond the sheet"), "{text}");
}

/// Under a long closed hem the part is two sheets thick over much of its area, which
/// Check Design reads as a hem, not as a part of two thicknesses.
#[test]
fn long_closed_hem_is_one_sheet_thickness() {
    let (mut doc, _) = plate();
    let h = hem(&mut doc, HemKind::Closed, HemPosition::OutsideOnEdge);
    if let Some(FeatureKind::Hem(x)) = doc.feature_mut(h).map(|f| &mut f.kind) {
        x.length = Dim::Value(60.0);
    }
    let st = built(&mut doc);
    clean(&sheet_check(&doc, &st));
}

#[test]
fn edit_suppress_save_and_reopen() {
    let (mut doc, _) = plate();
    let fl = flange(&mut doc, FlangePosition::BendAtEdge, 90.0, 20.0);
    let with = volume(&built(&mut doc));
    // Edit: a longer flange adds its extra length.
    if let Some(FeatureKind::Flange(f)) = doc.feature_mut(fl).map(|f| &mut f.kind) {
        f.length = Dim::Value(30.0);
    }
    let longer = volume(&built(&mut doc));
    assert!(near(longer - with, W * T * 10.0));
    // The part's parameters drive it: a thicker sheet rebuilds every feature.
    doc.variables.push(GlobalVariable { name: "t".into(), expr: "3".into(), comment: String::new() });
    doc.sheet_metal.as_mut().unwrap().thickness = Dim::Expr("t".into());
    // 3 mm steel needs a 3 mm bend.
    assert!(!doc.rebuild().errors.is_empty());
    doc.sheet_metal.as_mut().unwrap().bend_radius = Dim::Expr("t".into());
    let st = built(&mut doc);
    assert!(near(st.body.bounds().max.z, 30.0) && near(st.body.bounds().max.x, LEN + 6.0));
    // Save and reopen.
    let text = doc.to_json().unwrap();
    let mut back = Document::from_json(&text).unwrap();
    assert_eq!(back, doc);
    assert!(near(volume(&built(&mut back)), volume(&st)));
    // Suppressed, the flange leaves the plate.
    doc.feature_mut(fl).unwrap().suppressed = true;
    assert!(near(volume(&built(&mut doc)), LEN * W * 3.0));
}

#[test]
fn flange_then_hem_on_its_end_passes_check_design() {
    let (mut doc, _) = plate();
    let fl = flange(&mut doc, FlangePosition::OutsideOnEdge, 90.0, 30.0);
    let st = built(&mut doc);
    // The flange's top edge on its outside face (x = LEN); the hem folds outwards.
    let e = st
        .body
        .model_edges()
        .iter()
        .find(|e| {
            let m = (e.seg[0] + e.seg[1]) * 0.5;
            (m.z - 30.0).abs() < 1e-6 && (m.x - LEN).abs() < 1e-6
        })
        .map(|e| e.faces)
        .expect("outer top edge");
    let h = doc.add_feature(FeatureKind::Hem(HemFeature {
        edge: Some(e),
        kind: HemKind::Closed,
        ..Default::default()
    }));
    let st = built(&mut doc);
    assert!(doc.feature(h).unwrap().kind.dependencies().contains(&fl));
    let b = st.body.bounds();
    assert!(near(b.max.z, 30.0) && near(b.max.x, LEN + T), "{b:?}");
    let r = sheet_check(&doc, &st);
    clean(&r);
    assert_eq!(r.bends, 1);
}

#[test]
fn missing_parameters_and_edges_are_explained() {
    let (mut doc, bf) = plate();
    let fl = doc.add_feature(FeatureKind::Flange(FlangeFeature::default()));
    let text = format!("{:?}", doc.rebuild().errors.get(&fl).expect("refused"));
    assert!(text.contains("no edge is picked"), "{text}");
    doc.sheet_metal = None;
    let text = format!("{:?}", doc.rebuild().errors.get(&bf).expect("refused"));
    assert!(text.contains("no sheet metal parameters"), "{text}");
}
