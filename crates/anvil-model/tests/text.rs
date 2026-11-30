//! Issue #62: sketch text becomes exact profiles that extrude and cut, saves and reopens,
//! rebuilds when it changes, and fails in plain words when its font is missing
//! (`docs/re/sketch-entities.md`, "Text").

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use anvil_kernel::v2;
use anvil_model::*;
use anvil_sketch::text::{SketchText, OUTLINE_FONT, STROKE_FONT};
use anvil_sketch::Geom;
use std::f64::consts::PI;

fn extrude(doc: &mut Document, sketch: u32, depth: f64, op: BodyOp) -> u32 {
    doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
        sketch,
        end: EndCondition::Blind,
        depth: Dim::Value(depth),
        reverse: false,
        op,
        ..Default::default()
    }))
}

fn text_sketch(doc: &mut Document, t: SketchText) -> u32 {
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch.add_text(v2(0.0, 0.0), t);
    doc.add_feature(FeatureKind::Sketch(sf))
}

/// Total exact volume of the bodies a rebuild made.
fn volume(st: &BuildState) -> f64 {
    let exact = st.exact.as_ref().unwrap_or_else(|| panic!("not exact: {:?}", st.faceted_from));
    exact.iter().map(|b| anvil_brep::mass::exact_properties(b).expect("mass").volume).sum()
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * b.abs().max(1.0)
}

fn shoelace(p: &[anvil_kernel::Vec2]) -> f64 {
    (0..p.len()).map(|i| p[i].cross(p[(i + 1) % p.len()])).sum::<f64>() * 0.5
}

fn net_area(profiles: &[anvil_kernel::Profile]) -> f64 {
    profiles.iter().map(|p| p.area()).sum()
}

/// A single-line "I" is one straight stroke as tall as the text, so its profile is a
/// stadium: 21 x w plus the round ends, pi w^2 / 4.
#[test]
fn single_line_i_is_an_exact_stadium() {
    let mut t = SketchText::new("I", STROKE_FONT, 21.0);
    t.stroke = 2.0;
    let mut sk = anvil_sketch::Sketch::new();
    sk.add_text(v2(3.0, 4.0), t);
    let profiles = sk.profiles().expect("profiles");
    assert_eq!(profiles.len(), 1);
    assert!(near(net_area(&profiles), 42.0 + PI, 1e-12), "{}", net_area(&profiles));

    let mut doc = Document::new();
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch = sk;
    let s = doc.add_feature(FeatureKind::Sketch(sf));
    let ex = extrude(&mut doc, s, 5.0, BodyOp::Boss);
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    assert!(st.exact_features.contains(&ex));
    assert!(near(volume(&st), 5.0 * (42.0 + PI), 1e-9), "{}", volume(&st));
}

/// Letters with counters make one region each, with the counters as holes; the
/// regions' area is pinned for a known string at a known height.
#[test]
fn outline_word_regions_and_area() {
    let mut sk = anvil_sketch::Sketch::new();
    sk.add_text(v2(0.0, 0.0), SketchText::new("Bob 8", OUTLINE_FONT, 10.0));
    let profiles = sk.profiles().expect("profiles");
    // B, o, b and 8: four regions; B and 8 have two holes, o and b one.
    assert_eq!(profiles.len(), 4);
    let mut holes: Vec<usize> = profiles.iter().map(|p| p.holes.len()).collect();
    holes.sort_unstable();
    assert_eq!(holes, vec![1, 1, 2, 2]);
    let area = net_area(&profiles);
    assert!(near(area, BOB8_AREA, 1e-9), "{area}");
    // The exact area agrees with a fine polygon of the outlines.
    let poly: f64 = profiles
        .iter()
        .map(|p| {
            let a = |l: &anvil_kernel::Loop2| shoelace(&l.polyline(1e-5)).abs();
            a(&p.outer) - p.holes.iter().map(a).sum::<f64>()
        })
        .sum();
    assert!(near(poly, area, 1e-5), "{poly} vs {area}");
}

const BOB8_AREA: f64 = 115.461_825_178_465_18;

/// The extruded word's volume is its area times the depth, built exactly.
#[test]
fn extruded_word_volume() {
    let mut doc = Document::new();
    let t = SketchText::new("ANVIL", OUTLINE_FONT, 12.0);
    let s = text_sketch(&mut doc, t);
    let ex = extrude(&mut doc, s, 3.0, BodyOp::Boss);
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    assert!(st.exact_features.contains(&ex), "{:?}", st.faceted_from);
    let area = net_area(&doc.sketch(s).unwrap().sketch.profiles().unwrap());
    assert!(near(area, ANVIL_AREA, 1e-9), "{area}");
    assert!(near(volume(&st), 3.0 * ANVIL_AREA, 1e-8), "{}", volume(&st));
}

const ANVIL_AREA: f64 = 166.494_495_464_009_33;

/// Text cut into a plate: the plate loses the letters' volume, and the counter of the
/// "O" stays as an island.
#[test]
fn engraved_text_cuts_the_letters_out() {
    let mut doc = Document::new();
    let mut plate = SketchFeature::new(PlaneRef::Front);
    plate.sketch.add_rectangle(v2(-5.0, -5.0), v2(45.0, 15.0));
    let p = doc.add_feature(FeatureKind::Sketch(plate));
    extrude(&mut doc, p, 4.0, BodyOp::Boss);
    let mut sf = SketchFeature::new(PlaneRef::Front);
    sf.sketch.add_text(v2(0.0, 0.0), SketchText::new("OK", OUTLINE_FONT, 10.0));
    let area = net_area(&sf.sketch.profiles().unwrap());
    let s = doc.add_feature(FeatureKind::Sketch(sf));
    let cut = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
        sketch: s,
        end: EndCondition::Blind,
        depth: Dim::Value(1.5),
        reverse: true,
        op: BodyOp::Cut,
        ..Default::default()
    }));
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    assert!(st.exact_features.contains(&cut), "{:?}", st.faceted_from);
    assert!(near(volume(&st), 50.0 * 20.0 * 4.0 - 1.5 * area, 1e-8), "{}", volume(&st));
}

/// Changing the text, its font or its height rebuilds what is made from it.
#[test]
fn changing_the_text_rebuilds_its_features() {
    let mut doc = Document::new();
    let mut t = SketchText::new("I", STROKE_FONT, 21.0);
    t.stroke = 2.0;
    let s = text_sketch(&mut doc, t);
    extrude(&mut doc, s, 5.0, BodyOp::Boss);
    let v1 = volume(&doc.rebuild());
    assert!(near(v1, 5.0 * (42.0 + PI), 1e-9));

    let edit = |doc: &mut Document, f: &dyn Fn(&mut SketchText)| {
        let sf = doc.sketch_mut(s).unwrap();
        let Geom::Text { text, .. } = &mut sf.sketch.entities[0].geom else { panic!("not text") };
        f(text);
    };
    // Twice the height: the stroke stays 2 wide, the stadium is twice as long.
    edit(&mut doc, &|t| t.height = 42.0);
    let v2h = volume(&doc.rebuild());
    assert!(near(v2h, 5.0 * (84.0 + PI), 1e-8), "{v2h}");
    // Two letters: two stadiums.
    edit(&mut doc, &|t| t.text = "II".into());
    assert!(near(volume(&doc.rebuild()), 2.0 * 5.0 * (84.0 + PI), 1e-8));
    // Another font: a different volume, still exact.
    edit(&mut doc, &|t| t.font = OUTLINE_FONT.into());
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    assert!(!near(volume(&st), 2.0 * 5.0 * (84.0 + PI), 1e-3));
}

/// Text saves and reopens unchanged, and builds the same body.
#[test]
fn text_saves_and_reopens() {
    let mut doc = Document::new();
    let mut t = SketchText::new("Rev B\nAnvil", OUTLINE_FONT, 6.0);
    t.angle = 30.0;
    t.align = anvil_sketch::text::TextAlign::Center;
    t.width = 1.2;
    t.spacing = 1.1;
    t.mirror = true;
    let s = text_sketch(&mut doc, t);
    extrude(&mut doc, s, 2.0, BodyOp::Boss);
    let v = volume(&doc.rebuild());
    let json = doc.to_json().expect("save");
    let mut back = Document::from_json(&json).expect("reopen");
    assert_eq!(back.sketch(s).unwrap().sketch, doc.sketch(s).unwrap().sketch);
    assert!(near(volume(&back.rebuild()), v, 1e-12));
}

/// A part whose text names a font this version does not have opens, and the features
/// that use the text fail with a message that says what to do.
#[test]
fn missing_font_on_reopen_is_a_plain_error() {
    let mut doc = Document::new();
    let s = text_sketch(&mut doc, SketchText::new("LOGO", OUTLINE_FONT, 10.0));
    let ex = extrude(&mut doc, s, 2.0, BodyOp::Boss);
    let json = doc.to_json().expect("save").replace(OUTLINE_FONT, "Futura Bold");
    let mut back = Document::from_json(&json).expect("a missing font does not stop the part opening");
    let st = back.rebuild();
    let e = st.errors.get(&ex).unwrap_or_else(|| panic!("the extrude should fail: {:?}", st.errors));
    let msg = format!("{} {}", e.cause, e.suggestion);
    assert!(msg.contains("“Futura Bold” is not available"), "{msg}");
    assert!(msg.contains("choose Source Sans 3 or Hershey Sans"), "{msg}");
}

/// Touching letters are refused in words rather than making bad regions.
#[test]
fn touching_letters_are_refused() {
    let mut t = SketchText::new("WAVE", OUTLINE_FONT, 10.0);
    t.spacing = 0.6;
    let mut sk = anvil_sketch::Sketch::new();
    sk.add_text(v2(0.0, 0.0), t);
    match sk.profiles() {
        Err(anvil_sketch::ProfileError::Text {
            error: anvil_sketch::text::TextError::Overlap { .. },
            ..
        }) => {}
        other => panic!("expected an overlap error, got {other:?}"),
    }
}

/// Text inside a closed outline nests by the usual rule: the outline with the letter as
/// a hole, and the letter's counter as an island.
#[test]
fn text_inside_an_outline_nests() {
    let mut sk = anvil_sketch::Sketch::new();
    sk.add_rectangle(v2(-5.0, -5.0), v2(15.0, 15.0));
    sk.add_text(v2(0.0, 0.0), SketchText::new("o", OUTLINE_FONT, 10.0));
    let profiles = sk.profiles().expect("profiles");
    assert_eq!(profiles.len(), 2);
    let plate = profiles.iter().find(|p| p.holes.len() == 1).expect("the plate has the letter as a hole");
    let island = profiles.iter().find(|p| p.holes.is_empty()).expect("the counter is an island");
    let letter = {
        let mut o = anvil_sketch::Sketch::new();
        o.add_text(v2(0.0, 0.0), SketchText::new("o", OUTLINE_FONT, 10.0));
        net_area(&o.profiles().unwrap())
    };
    assert!(
        near(plate.area() + island.area() + letter, 400.0, 1e-9),
        "{}",
        plate.area() + island.area() + letter
    );
}
