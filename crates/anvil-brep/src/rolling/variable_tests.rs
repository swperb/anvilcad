//! Variable fillets and chamfers (issue #144) against brep-bench's closed forms
//! (`docs/re/variable-size-blends.md` lists the cases).

use super::*;
use crate::blend::{Blend, blend_chain_varying, edge_near};
use crate::extrude::extrude;
use crate::profile::{Loop2, Segment, build_regions};
use crate::size_law::{SizeLaw, Station, Transition};
use crate::{mass, tess};
use glam::DVec2;
use std::f64::consts::PI;

/// Volume and area, tessellated finely.
fn measure(solids: &[Solid]) -> (f64, f64) {
    let params = tess::TessParams { chord: 1e-4, max_angle: 0.01 };
    solids.iter().fold((0.0, 0.0), |(v, a), s| {
        check::validate(s).expect("valid");
        let m = tess::tessellate(s, &params).expect("tess");
        assert!(m.is_watertight(), "not watertight");
        let p = mass::properties(&m);
        (v + p.volume, a + p.area)
    })
}

fn prism(loops: &[Loop2], frame: &Frame, z0: f64, z1: f64) -> Solid {
    let r = build_regions(loops).expect("region");
    extrude(frame, &r[0], z0, z1).expect("prism")
}

fn polygon(p: &[(f64, f64)]) -> Loop2 {
    let p: Vec<DVec2> = p.iter().map(|q| DVec2::new(q.0, q.1)).collect();
    Loop2::new((0..p.len()).map(|i| Segment::Line { a: p[i], b: p[(i + 1) % p.len()] }).collect())
}

fn cube() -> Solid {
    prism(&[polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)])], &Frame::world(), 0.0, 10.0)
}

/// The edge `e`'s point at the fraction `at` of its parameter from its start vertex
/// (which is its length on the lines and arcs used here).
fn point_on(s: &Solid, e: EdgeId, at: f64) -> DVec3 {
    let edge = s.edge(e).expect("edge");
    edge.curve.eval(edge.t0 + (edge.t1 - edge.t0) * at)
}

/// Stations at the fractions `ats` of edge `e`, sized by `size` of the point there.
fn stations(s: &Solid, e: EdgeId, ats: &[f64], size: impl Fn(DVec3) -> (f64, Option<f64>)) -> Vec<Station> {
    ats.iter()
        .map(|&at| {
            let (size, other) = size(point_on(s, e, at));
            Station { edge: e, at, size, other }
        })
        .collect()
}

fn law(stations: Vec<Station>, transition: Transition) -> SizeLaw {
    SizeLaw { stations, transition }
}

fn check(got: (f64, f64), volume: f64, area: f64, tol: f64) {
    assert!((got.0 - volume).abs() / volume < tol, "volume {} vs {volume}", got.0);
    assert!((got.1 - area).abs() / area < tol, "area {} vs {area}", got.1);
}

#[test]
fn radius_growing_along_a_cube_edge() {
    // fillet/variable-radius-edge: r = 1 + z/10 on the edge x = y = 10.
    let s = cube();
    let e = edge_near(&s, DVec3::new(10.0, 10.0, 5.0), 1e-6).expect("edge");
    let r = |p: DVec3| (1.0 + p.z / 10.0, None);
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::Fillet(1.0),
        &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
        1,
    )
    .expect("fillet");
    let q = 1.0 - PI / 4.0;
    let i = 1.571_504_059_785_222_1;
    check(measure(&out), 1000.0 - 70.0 / 3.0 * q, 570.0 - 5.0 * q + 15.0 * i, 1e-6);
}

#[test]
fn radius_growing_along_an_obtuse_edge() {
    // fillet/variable-radius-obtuse-edge: a hexagonal prism of side 6, r = 1 + 3z/10.
    let hex: Vec<(f64, f64)> =
        (0..6).map(|k| ((k as f64 * PI / 3.0).cos() * 6.0, (k as f64 * PI / 3.0).sin() * 6.0)).collect();
    let s = prism(&[polygon(&hex)], &Frame::world(), 0.0, 10.0);
    let e = edge_near(&s, DVec3::new(6.0, 0.0, 5.0), 1e-6).expect("edge");
    let r = |p: DVec3| (1.0 + 0.3 * p.z, None);
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::Fillet(1.0),
        &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
        1,
    )
    .expect("fillet");
    let q = 1.0 / 3f64.sqrt() - PI / 6.0;
    let i = 1.047_794_836_705_218_1;
    let area = 108.0 * 3f64.sqrt() + 360.0 - 50.0 / 3f64.sqrt() - 17.0 * q + 25.0 * i;
    check(measure(&out), 540.0 * 3f64.sqrt() - 70.0 * q, area, 1e-6);
}

#[test]
fn radius_growing_along_an_inside_edge() {
    // fillet/variable-radius-concave-edge: the L through (0, 0), (20, 0), (20, 4), (6, 4),
    // (6, 12), (0, 12) as (x, z), 10 deep in y; r = 1 + y/5 on its inside edge.
    // The sketch plane faces -y, so its x is x and its y is z, extruded to y = 0..10.
    let frame = Frame::new(DVec3::ZERO, -DVec3::Y, DVec3::X).expect("frame");
    let l = polygon(&[(0.0, 0.0), (20.0, 0.0), (20.0, 4.0), (6.0, 4.0), (6.0, 12.0), (0.0, 12.0)]);
    let s = prism(&[l], &frame, -10.0, 0.0);
    let e = edge_near(&s, DVec3::new(6.0, 5.0, 4.0), 1e-6).expect("edge");
    let r = |p: DVec3| (1.0 + p.y / 5.0, None);
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::Fillet(1.0),
        &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
        1,
    )
    .expect("fillet");
    let q = 1.0 - PI / 4.0;
    let i = 1.573_624_503_335_686;
    check(measure(&out), 1280.0 + 130.0 / 3.0 * q, 856.0 + 10.0 * q + 20.0 * i, 1e-6);
}

/// The half of the cylinder of radius 5 on the z axis from z = 0 to 6 on the side x >= 0,
/// and its curved top rim, from (0, -5, 6) round to (0, 5, 6).
fn half_cylinder() -> (Solid, EdgeId) {
    let half = Loop2::new(vec![
        Segment::Arc { center: DVec2::ZERO, radius: 5.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(0.0, 5.0), b: DVec2::new(0.0, -5.0) },
    ]);
    let s = prism(&[half], &Frame::world(), 0.0, 6.0);
    let e = edge_near(&s, DVec3::new(5.0, 0.0, 6.0), 1e-6).expect("rim");
    (s, e)
}

/// The angle round the z axis, from +x towards +y.
fn phi(p: DVec3) -> f64 {
    p.y.atan2(p.x)
}

#[test]
fn radius_growing_round_a_half_cylinder_rim() {
    // fillet/variable-radius-semicircular-rim: r = 3/2 + phi/pi.
    let (s, e) = half_cylinder();
    let r = |p: DVec3| (1.5 + phi(p) / PI, None);
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::Fillet(1.0),
        &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
        1,
    )
    .expect("fillet");
    // The rim's flat faces tessellate a little short: a constant round on this rim comes
    // out 1.5e-5 under its closed form at this tessellation too.
    check(measure(&out), 228.318_603_813_644_36, 221.090_308_600_326_84, 3e-5);
}

#[test]
fn chamfer_one_distance_growing_along_a_cube_edge() {
    // chamfer/variable-distance-edge: d1 = 1 + z/5 on the face x = 10, d2 = 2 on y = 10.
    let s = cube();
    let e = edge_near(&s, DVec3::new(10.0, 10.0, 5.0), 1e-6).expect("edge");
    let along = (0..s.faces.len())
        .find(|&f| crate::boolean::face_contains(&s, f, DVec3::new(10.0, 5.0, 5.0)))
        .expect("face x = 10");
    let d = |p: DVec3| (1.0 + p.z / 5.0, Some(2.0));
    let b = Blend::ChamferDistances { distance: 1.0, other: 2.0, along };
    let out =
        blend_chain_varying(&s, &[(e, 0)], b, &law(stations(&s, e, &[0.0, 1.0], d), Transition::Straight), 1)
            .expect("chamfer");
    check(measure(&out), 980.0, 584.681_813_375_305_5, 1e-6);
}

#[test]
fn chamfer_growing_round_a_half_cylinder_rim() {
    // chamfer/variable-distance-semicircular-rim: d = 3/2 + phi/pi on both faces.
    let (s, e) = half_cylinder();
    let d = |p: DVec3| (1.5 + phi(p) / PI, None);
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::Chamfer(1.0),
        &law(stations(&s, e, &[0.0, 1.0], d), Transition::Straight),
        1,
    )
    .expect("chamfer");
    // Tessellated as the round on this rim is (above).
    check(measure(&out), 219.256_987_281_787_64, 215.007_650_536_986_86, 3e-5);
}

#[test]
fn stations_between_the_vertices() {
    // A cube edge with a station half way: straight from 1 up to 2.5 and back down to 2,
    // a kink at the middle station.
    let s = cube();
    let e = edge_near(&s, DVec3::new(10.0, 10.0, 5.0), 1e-6).expect("edge");
    let r = |p: DVec3| (if p.z < 5.0 { 1.0 + 0.3 * p.z } else { 2.5 - 0.1 * (p.z - 5.0) }, None);
    let st = stations(&s, e, &[0.0, 0.5, 1.0], r);
    let out = blend_chain_varying(&s, &[(e, 0)], Blend::Fillet(1.0), &law(st, Transition::Straight), 1)
        .expect("fillet");
    // The integral of r squared over each straight piece: h (a^2 + ab + b^2) / 3.
    let piece = |a: f64, b: f64| 5.0 * (a * a + a * b + b * b) / 3.0;
    let want = 1000.0 - (1.0 - PI / 4.0) * (piece(1.0, 2.5) + piece(2.5, 2.0));
    let (v, _) = measure(&out);
    assert!((v - want).abs() / want < 1e-6, "{v} vs {want}");

    // Smooth through stations on one line is that line: the cube edge's closed form.
    let r = |p: DVec3| (1.0 + p.z / 10.0, None);
    let st = stations(&s, e, &[0.0, 0.25, 0.5, 1.0], r);
    let out = blend_chain_varying(&s, &[(e, 0)], Blend::Fillet(1.0), &law(st, Transition::Smooth), 1)
        .expect("fillet");
    let want = 1000.0 - 70.0 / 3.0 * (1.0 - PI / 4.0);
    let (v, _) = measure(&out);
    assert!((v - want).abs() / want < 1e-6, "{v} vs {want}");
}

#[test]
fn conic_and_angle_profiles_vary_too() {
    // A conic round's corner area grows with the square of its radius, as does an angle
    // chamfer's triangle, so with r = 1 + z/10 each removes 70/3 times its area at r = 1.
    let s = cube();
    let e = edge_near(&s, DVec3::new(10.0, 10.0, 5.0), 1e-6).expect("edge");
    let r = |p: DVec3| (1.0 + p.z / 10.0, None);
    let along = (0..s.faces.len())
        .find(|&f| crate::boolean::face_contains(&s, f, DVec3::new(10.0, 5.0, 5.0)))
        .expect("face x = 10");
    let angle = 30f64.to_radians();
    for blend in [
        Blend::Profiled { radius: 1.0, profile: crate::blend::Profile::ConicRho(0.7) },
        Blend::ChamferAngle { distance: 1.0, angle, along },
    ] {
        // The area at r = 1, from the constant blend over the cube's height of 10.
        let constant = crate::blend::blend_chain(&s, &[(e, 0)], blend, 1).expect("constant");
        let unit = (1000.0 - measure(&constant).0) / 10.0;
        let out = blend_chain_varying(
            &s,
            &[(e, 0)],
            blend,
            &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
            1,
        )
        .expect("variable");
        let want = 1000.0 - 70.0 / 3.0 * unit;
        let (v, _) = measure(&out);
        assert!((v - want).abs() / want < 1e-6, "{blend:?}: {v} vs {want}");
    }
    // The angle chamfer's triangle has legs d and d tan 30 degrees.
    let unit = 0.5 * angle.tan();
    let out = blend_chain_varying(
        &s,
        &[(e, 0)],
        Blend::ChamferAngle { distance: 1.0, angle, along },
        &law(stations(&s, e, &[0.0, 1.0], r), Transition::Straight),
        1,
    )
    .expect("angle");
    let want = 1000.0 - 70.0 / 3.0 * unit;
    assert!((measure(&out).0 - want).abs() / want < 1e-6);
}

#[test]
fn bad_laws_are_refused() {
    let s = cube();
    let e = edge_near(&s, DVec3::new(10.0, 10.0, 5.0), 1e-6).expect("edge");
    let other = edge_near(&s, DVec3::new(5.0, 0.0, 10.0), 1e-6).expect("edge");
    let one = |edge, at, size| Station { edge, at, size, other: None };
    for bad in [
        vec![],
        vec![one(e, 0.0, -1.0)],
        // Zero, even at an end, is refused until a round can come to a point.
        vec![one(e, 0.0, 0.0), one(e, 1.0, 2.0)],
        vec![one(e, 0.0, f64::NAN)],
        vec![one(e, 1.5, 1.0)],
        vec![one(other, 0.5, 1.0)],
        vec![one(e, 0.5, 1.0), one(e, 0.5, 2.0)],
    ] {
        let r = blend_chain_varying(&s, &[(e, 0)], Blend::Fillet(1.0), &law(bad, Transition::Straight), 1);
        assert!(matches!(r, Err(KernelError::InvalidInput(_))), "{r:?}");
    }
}

/// An elliptic cylinder of semi-axes 10 and 6 from z = 0 to 8, and its top rim (one closed
/// edge, whose parameter speed is not constant).
fn elliptic_cylinder() -> (Solid, EdgeId) {
    let s =
        prism(&[Loop2::new(vec![Segment::ellipse(DVec2::ZERO, 10.0, 6.0, 0.0)])], &Frame::world(), 0.0, 8.0);
    let e = (0..s.edges.len() as u32)
        .map(EdgeId)
        .find(|id| {
            s.edge(*id).is_some_and(|e| {
                matches!(e.curve, Curve::Ellipse { .. }) && (e.curve.eval(e.t0).z - 8.0).abs() < 1e-9
            })
        })
        .expect("rim");
    (s, e)
}

#[test]
fn lengths_along_an_ellipse() {
    let (s, e) = elliptic_cylinder();
    let (legs, closed) = run_in_order(&s, &[e]).expect("run");
    assert!(closed && legs.len() == 1);
    // Ramanujan's second approximation, good to about 1e-11 at this eccentricity.
    let (a, b) = (10.0f64, 6.0f64);
    let h = ((a - b) / (a + b)).powi(2);
    let perimeter = PI * (a + b) * (1.0 + 3.0 * h / (10.0 + (4.0 - 3.0 * h).sqrt()));
    let len = legs[0].length_to(1.0);
    assert!((len - perimeter).abs() / perimeter < 1e-9, "{len} vs {perimeter}");
    // By symmetry, a quarter and a half of the length fall at a quarter and a half of the
    // parameter, and an eighth of it does not fall at an eighth.
    assert!((legs[0].param_for(0.25 * len) - 0.25).abs() < 1e-9);
    assert!((legs[0].param_for(0.5 * len) - 0.5).abs() < 1e-9);
    let eighth = legs[0].param_for(0.125 * len);
    assert!((legs[0].length_to(eighth) - 0.125 * len).abs() < 1e-9 * len);
    assert!((eighth - 0.125).abs() > 1e-3);
}

#[test]
fn equal_stations_round_a_closed_rim_match_the_constant_round() {
    let (s, e) = elliptic_cylinder();
    let constant = rolling_tool(&s, e, Blend::Fillet(1.0), 0).expect("constant");
    let out =
        crate::boolean::boolean_with_contacts(&s, &constant.0, crate::boolean::BoolOp::Subtract, &constant.2)
            .expect("constant");
    let want = measure(&out);
    let st = [0.0, 0.3, 0.7].iter().map(|&at| Station { edge: e, at, size: 1.0, other: None }).collect();
    let out = blend_chain_varying(&s, &[(e, 0)], Blend::Fillet(1.0), &law(st, Transition::Smooth), 1)
        .expect("variable");
    let got = measure(&out);
    assert!((got.0 - want.0).abs() / want.0 < 1e-9, "{got:?} vs {want:?}");
}
