//! Issue #92: a flat pattern written as DXF and read back has the outline's exact lines,
//! arcs and circles, and each bend line on its direction's layer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use anvil_drawing::dxf::{Entity, read_dxf};
use anvil_drawing::flat_dxf::{BEND_DOWN, BEND_UP, OUTLINE, write_flat_pattern_dxf};
use anvil_kernel::{Vec3, v2};
use anvil_model::*;
use glam::DVec2;
use std::f64::consts::PI;

const T: f64 = 2.0;
const R: f64 = 2.0;
const K: f64 = 0.4;

/// A 100 x 40 plate with its -x end rounded to a half circle of radius 20 and a 10 mm
/// hole at (30, 20), and a square flange 20 long at its +x end, bent up or down.
fn part(down: bool) -> Document {
    let mut doc = Document::new();
    doc.sheet_metal =
        Some(SheetMetal { thickness: Dim::Value(T), bend_radius: Dim::Value(R), k_factor: Dim::Value(K) });
    let mut sf = SketchFeature::new(PlaneRef::Front);
    let s = &mut sf.sketch;
    let p: Vec<_> = [(0.0, 0.0), (100.0, 0.0), (100.0, 40.0), (0.0, 40.0)]
        .into_iter()
        .map(|(x, y)| s.add_point(v2(x, y)))
        .collect();
    s.add_line(p[0], p[1]);
    s.add_line(p[1], p[2]);
    s.add_line(p[2], p[3]);
    let c = s.add_point(v2(0.0, 20.0));
    s.add_arc(c, p[3], p[0]);
    let h = s.add_point(v2(30.0, 20.0));
    s.add_circle(h, 5.0);
    let sk = doc.add_feature(FeatureKind::Sketch(sf));
    doc.add_feature(FeatureKind::BaseFlange(BaseFlangeFeature::new(sk)));
    let st = doc.rebuild();
    assert!(st.errors.is_empty(), "{:?}", st.errors);
    let at = Vec3 { x: 100.0, y: 20.0, z: if down { 0.0 } else { T } };
    let edge = st
        .body
        .model_edges()
        .iter()
        .find(|e| ((e.seg[0] + e.seg[1]) * 0.5 - at).length() < 1e-6)
        .map(|e| e.faces)
        .expect("the plate's end edge");
    doc.add_feature(FeatureKind::Flange(FlangeFeature {
        edge: Some(edge),
        length: Dim::Value(20.0),
        angle: Dim::Value(90.0),
        position: FlangePosition::BendAtEdge,
        ..Default::default()
    }));
    doc
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn near2(a: DVec2, b: DVec2) -> bool {
    a.distance(b) < 1e-6
}

fn on<'a>(file: &'a [Entity], layer: &str, kind: &str) -> Vec<&'a Entity> {
    file.iter().filter(|e| e.layer() == layer && e.kind == kind).collect()
}

#[test]
fn flat_pattern_dxf_reads_back_exactly() {
    for down in [false, true] {
        let mut doc = part(down);
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let fp = doc.flat_pattern(&st).unwrap_or_else(|e| panic!("{e:?}"));
        let file = read_dxf(&write_flat_pattern_dxf(&fp)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(file.version.as_deref(), Some("AC1009"));
        let names: Vec<&str> = file.layers.iter().map(|l| l.0.as_str()).collect();
        assert_eq!(names, vec![OUTLINE, BEND_UP, BEND_DOWN]);

        // Flat, the flange runs on from x = 100: its bend takes BA and its straight part
        // 20 - (R + T).
        let ba = 0.5 * PI * (R + K * T);
        let end = 100.0 + ba + 20.0 - (R + T);
        let lines = on(&file.entities, OUTLINE, "LINE");
        assert_eq!(lines.len(), 3, "{lines:?}");
        let ends = |e: &Entity| (e.point(10).unwrap(), e.point(11).unwrap());
        for (a, b) in [((0.0, 0.0), (end, 0.0)), ((end, 0.0), (end, 40.0)), ((end, 40.0), (0.0, 40.0))] {
            let (a, b) = (DVec2::new(a.0, a.1), DVec2::new(b.0, b.1));
            assert!(
                lines.iter().any(|l| {
                    let (p, q) = ends(l);
                    (near2(p, a) && near2(q, b)) || (near2(p, b) && near2(q, a))
                }),
                "no line {a} to {b}: {lines:?}"
            );
        }
        let [arc] = on(&file.entities, OUTLINE, "ARC")[..] else { panic!("one arc") };
        assert!(near2(arc.point(10).unwrap(), DVec2::new(0.0, 20.0)) && near(arc.num(40).unwrap(), 20.0));
        assert!(near(arc.num(50).unwrap(), 90.0) && near(arc.num(51).unwrap(), 270.0), "{arc:?}");
        let [hole] = on(&file.entities, OUTLINE, "CIRCLE")[..] else { panic!("one circle") };
        assert!(near2(hole.point(10).unwrap(), DVec2::new(30.0, 20.0)) && near(hole.num(40).unwrap(), 5.0));

        // The bend line, across the sheet halfway through the bend.
        let (layer, other) = if down { (BEND_DOWN, BEND_UP) } else { (BEND_UP, BEND_DOWN) };
        assert!(on(&file.entities, other, "LINE").is_empty());
        let [bend] = on(&file.entities, layer, "LINE")[..] else { panic!("one bend line") };
        let (p, q) = ends(bend);
        let x = 100.0 + 0.5 * ba;
        assert!(near(p.x, x) && near(q.x, x) && near((p.y - q.y).abs(), 40.0), "{bend:?}");
        assert_eq!(file.layers[if down { 2 } else { 1 }].1, "DASHED");
    }
}
