use super::*;
use crate::{mass, tess};
use glam::DVec3;
use std::f64::consts::PI;

/// A closed polygon of lines.
fn polygon(pts: &[DVec2]) -> Loop2 {
    Loop2::new((0..pts.len()).map(|i| Segment::Line { a: pts[i], b: pts[(i + 1) % pts.len()] }).collect())
}

fn region(loops: &[Loop2]) -> Region {
    let mut r = build_regions(loops).expect("region");
    assert_eq!(r.len(), 1);
    r.remove(0)
}

/// Revolves about the sketch's y axis (sketch x is the distance from it).
fn turn(r: &Region, angle: f64) -> Solid {
    revolve(&Frame::world(), r, DVec2::ZERO, DVec2::Y, angle).expect("revolve")
}

/// Finely tessellated volume, checked watertight.
fn volume(s: &Solid) -> f64 {
    let m = tess::tessellate(s, &tess::TessParams { chord: 1e-4, max_angle: 0.01 }).expect("tess");
    assert!(m.is_watertight(), "not watertight");
    mass::properties(&m).volume
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs().max(1.0)
}

fn pts(p: &[(f64, f64)]) -> Vec<DVec2> {
    p.iter().map(|&(x, y)| DVec2::new(x, y)).collect()
}

#[test]
fn tube_full_and_partial() {
    // Radii 2 to 5, height 3: cylinders inside and out, flat rings top and bottom.
    let r = region(&[polygon(&pts(&[(2.0, 0.0), (5.0, 0.0), (5.0, 3.0), (2.0, 3.0)]))]);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().any(|f| matches!(f.surface, Surface::Cylinder { .. })));
    assert!(close(volume(&s), 63.0 * PI, 1e-4), "{}", volume(&s));
    let q = turn(&r, 0.5 * PI);
    assert!(close(volume(&q), 63.0 * PI / 4.0, 1e-4), "{}", volume(&q));
    assert!(
        q.faces.iter().any(|f| f.tag == FaceTag::StartCap)
            && q.faces.iter().any(|f| f.tag == FaceTag::EndCap)
    );
}

#[test]
fn turned_towards_the_sketch_normal() {
    // A positive quarter turn of a profile on +x carries it towards +z; a negative
    // one towards -z, and a profile on -x mirrors that.
    let r = region(&[polygon(&pts(&[(2.0, 0.0), (5.0, 0.0), (5.0, 3.0), (2.0, 3.0)]))]);
    let up = turn(&r, 0.5 * PI);
    assert!(up.vertices.iter().all(|v| v.point.z >= -1e-9 && v.point.x >= -1e-9));
    let down = turn(&r, -0.5 * PI);
    assert!(down.vertices.iter().all(|v| v.point.z <= 1e-9 && v.point.x >= -1e-9));
    let left = region(&[polygon(&pts(&[(-5.0, 0.0), (-2.0, 0.0), (-2.0, 3.0), (-5.0, 3.0)]))]);
    let l = turn(&left, 0.5 * PI);
    assert!(l.vertices.iter().all(|v| v.point.z >= -1e-9 && v.point.x <= 1e-9));
    assert!(close(volume(&l), 63.0 * PI / 4.0, 1e-4));
}

#[test]
fn solid_cylinder_from_a_profile_on_the_axis() {
    let r = region(&[polygon(&pts(&[(0.0, 0.0), (2.0, 0.0), (2.0, 5.0), (0.0, 5.0)]))]);
    let s = turn(&r, TAU);
    assert_eq!(s.faces.len(), 3);
    assert!(close(volume(&s), 20.0 * PI, 1e-4), "{}", volume(&s));
    let h = turn(&r, PI);
    assert!(close(volume(&h), 10.0 * PI, 1e-4), "{}", volume(&h));
}

#[test]
fn pointed_cones() {
    // A right triangle on the axis sweeps a cone with its tip on the axis.
    let r = region(&[polygon(&pts(&[(0.0, 0.0), (3.0, 0.0), (0.0, 4.0)]))]);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().any(|f| matches!(f.surface, Surface::Cone { apex: true, .. })));
    assert!(close(volume(&s), 12.0 * PI, 1e-4), "{}", volume(&s));
    assert!(close(volume(&turn(&r, 0.75 * PI)), 12.0 * PI * 0.375, 1e-4));
    // Upside down, and a triangle touching the axis at one corner (two tips there).
    let r = region(&[polygon(&pts(&[(0.0, 4.0), (3.0, 4.0), (0.0, 0.0)]))]);
    assert!(close(volume(&turn(&r, TAU)), 12.0 * PI, 1e-4));
    let r = region(&[polygon(&pts(&[(0.0, 1.0), (3.0, 0.0), (3.0, 2.0)]))]);
    let s = turn(&r, TAU);
    assert!(close(volume(&s), 12.0 * PI, 1e-4), "{}", volume(&s));
    // A frustum: a cone that does not reach the axis.
    let r = region(&[polygon(&pts(&[(1.0, 0.0), (4.0, 0.0), (2.0, 3.0), (1.0, 3.0)]))]);
    let want = PI * 3.0 / 3.0 * (16.0 + 8.0 + 4.0) - PI * 3.0;
    assert!(close(volume(&turn(&r, TAU)), want, 1e-4), "{} vs {want}", volume(&turn(&r, TAU)));
}

#[test]
fn spheres() {
    // A half disc on the axis: a ball, split into two caps for a full turn.
    let half = Loop2::new(vec![
        Segment::Arc { center: DVec2::ZERO, radius: 3.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(0.0, 3.0), b: DVec2::new(0.0, -3.0) },
    ]);
    let r = region(&[half]);
    let s = turn(&r, TAU);
    assert_eq!(s.faces.len(), 2);
    assert!(close(volume(&s), 36.0 * PI, 1e-4), "{}", volume(&s));
    // A wedge of it (both poles on its faces).
    assert!(close(volume(&turn(&r, 0.5 * PI)), 9.0 * PI, 1e-4));
    assert!(close(volume(&turn(&r, 1.5 * PI)), 27.0 * PI, 1e-4));
    // A dome on a cylinder: the arc reaches the axis at its top only.
    let dome = Loop2::new(vec![
        Segment::Line { a: DVec2::new(0.0, 0.0), b: DVec2::new(3.0, 0.0) },
        Segment::Line { a: DVec2::new(3.0, 0.0), b: DVec2::new(3.0, 2.0) },
        Segment::Arc { center: DVec2::new(0.0, 2.0), radius: 3.0, start: 0.0, sweep: 0.5 * PI },
        Segment::Line { a: DVec2::new(0.0, 5.0), b: DVec2::new(0.0, 0.0) },
    ]);
    let want = 18.0 * PI + 18.0 * PI;
    assert!(close(volume(&turn(&region(&[dome]), TAU)), want, 1e-4));
}

#[test]
fn tori() {
    // A circle off the axis: a ring torus, 2 pi^2 R r^2.
    let c = Loop2::new(vec![Segment::circle(DVec2::new(5.0, 1.0), 2.0)]);
    let r = region(&[c]);
    let s = turn(&r, TAU);
    // Two faces, the tube's outer and inner halves. (A torus this fine meets the
    // tessellator's cap on grid points, so its volume is good to 1e-3 here.)
    assert_eq!(s.faces.len(), 2);
    assert!(close(volume(&s), 40.0 * PI * PI, 1e-3), "{}", volume(&s));
    assert!(close(volume(&turn(&r, PI)), 20.0 * PI * PI, 1e-3), "{}", volume(&turn(&r, PI)));
    // A rounded corner: a rectangle with one corner filleted, partly turned.
    let fillet = Loop2::new(vec![
        Segment::Line { a: DVec2::new(2.0, 0.0), b: DVec2::new(5.0, 0.0) },
        Segment::Line { a: DVec2::new(5.0, 0.0), b: DVec2::new(5.0, 2.0) },
        Segment::Arc { center: DVec2::new(4.0, 2.0), radius: 1.0, start: 0.0, sweep: 0.5 * PI },
        Segment::Line { a: DVec2::new(4.0, 3.0), b: DVec2::new(2.0, 3.0) },
        Segment::Line { a: DVec2::new(2.0, 3.0), b: DVec2::new(2.0, 0.0) },
    ]);
    // Pappus: the volume is the turn times the area's first moment about the axis.
    // The rectangle (area 9, centroid 3.5 out) loses the corner outside the arc: the
    // unit square at 4..5 less a quarter disc, whose moment about the line through the
    // arc's centre is 1/2 - 1/3.
    let moment = 9.0 * 3.5 - ((1.0 - PI / 4.0) * 4.0 + 1.0 / 6.0);
    let s = turn(&region(&[fillet]), TAU);
    assert!(s.faces.iter().any(|f| matches!(f.surface, Surface::Torus { .. })));
    assert!(close(volume(&s), TAU * moment, 1e-4), "{} vs {}", volume(&s), TAU * moment);
}

#[test]
fn partial_turn_of_a_ring_with_a_hole() {
    // A square ring partly turned: its hole becomes a tunnel through the caps.
    let outer = polygon(&pts(&[(2.0, 0.0), (6.0, 0.0), (6.0, 4.0), (2.0, 4.0)]));
    let hole = polygon(&pts(&[(3.0, 1.0), (5.0, 1.0), (5.0, 3.0), (3.0, 3.0)]));
    let r = region(&[outer, hole]);
    let s = turn(&r, PI);
    // Area 12, centroid at 4 from the axis: half a turn sweeps 12 * 4 * pi.
    assert!(close(volume(&s), 48.0 * PI, 1e-4), "{}", volume(&s));
    assert_eq!(check::genus(&s).expect("valid"), 1);
    assert!(matches!(
        revolve(&Frame::world(), &r, DVec2::ZERO, DVec2::Y, TAU),
        Err(KernelError::Unsupported(_))
    ));
}

#[test]
fn refuses_bad_profiles() {
    let across = region(&[polygon(&pts(&[(-1.0, 0.0), (2.0, 0.0), (2.0, 2.0), (-1.0, 2.0)]))]);
    assert!(revolve(&Frame::world(), &across, DVec2::ZERO, DVec2::Y, TAU).is_err());
    // A circle reaching past the axis's side? No: one whose circle reaches the axis.
    let c = region(&[Loop2::new(vec![
        Segment::Arc { center: DVec2::new(1.5, 0.0), radius: 1.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(1.5, 1.0), b: DVec2::new(1.5, -1.0) },
    ])]);
    assert!(revolve(&Frame::world(), &c, DVec2::new(0.0, 0.0), DVec2::Y, TAU).is_ok());
    assert!(revolve(&Frame::world(), &across, DVec2::ZERO, DVec2::Y, 0.0).is_err());
}

#[test]
fn tilted_sketch_and_axis() {
    // The same tube in a tilted sketch, about a slanted axis away from the origin.
    let f = Frame::new(DVec3::new(5.0, -2.0, 7.0), DVec3::new(1.0, 1.0, 1.0), DVec3::X).expect("frame");
    let axis_dir = DVec2::new(1.0, 2.0).normalize();
    let across = axis_dir.perp();
    let o = DVec2::new(3.0, -1.0);
    let p = |r: f64, h: f64| o + across * r + axis_dir * h;
    let l = polygon(&[p(2.0, 0.0), p(5.0, 0.0), p(5.0, 3.0), p(2.0, 3.0)]);
    let s = revolve(&f, &region(&[l]), o, axis_dir, TAU).expect("revolve");
    assert!(close(volume(&s), 63.0 * PI, 1e-4), "{}", volume(&s));
}

#[test]
fn revolved_bodies_in_booleans() {
    use crate::boolean::{BoolOp, boolean};
    use crate::extrude::extrude;
    let bar = |c: DVec3, axis: DVec3, r: f64, z0: f64, z1: f64| {
        let hint = if axis.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
        let f = Frame::new(c, axis, hint).expect("frame");
        let reg = build_regions(&[Loop2::new(vec![Segment::circle(DVec2::ZERO, r)])]).expect("region");
        extrude(&f, &reg[0], z0, z1).expect("bar")
    };
    let fine = |s: &[Solid]| -> f64 {
        s.iter()
            .map(|x| {
                check::validate(x).expect("valid");
                volume(x)
            })
            .sum()
    };
    // A flange (radii 2 to 5, 3 thick, about the y axis) with a bolt hole along y.
    let flange = turn(&region(&[polygon(&pts(&[(2.0, 0.0), (5.0, 0.0), (5.0, 3.0), (2.0, 3.0)]))]), TAU);
    let bolt = bar(DVec3::new(3.5, 0.0, 0.0), DVec3::Y, 0.5, -1.0, 4.0);
    let d = boolean(&flange, &bolt, BoolOp::Subtract).expect("subtract");
    assert!(close(fine(&d), 63.0 * PI - 0.75 * PI, 1e-4), "{}", fine(&d));
    // A ball drilled across its axis: the drill meets both caps.
    let half = Loop2::new(vec![
        Segment::Arc { center: DVec2::ZERO, radius: 3.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(0.0, 3.0), b: DVec2::new(0.0, -3.0) },
    ]);
    let ball = turn(&region(&[half]), TAU);
    let drill = bar(DVec3::new(-5.0, 0.0, 0.0), DVec3::X, 1.0, 0.0, 10.0);
    let d = boolean(&ball, &drill, BoolOp::Subtract).expect("subtract");
    let i = boolean(&ball, &drill, BoolOp::Intersect).expect("intersect");
    assert!(close(fine(&d) + fine(&i), 36.0 * PI, 1e-4), "{} + {}", fine(&d), fine(&i));
    // The hole through a ball: a cylinder of radius 1 and length 2 sqrt(8), plus two caps.
    let h = 8f64.sqrt();
    let cap = PI * (3.0 - h).powi(2) * (9.0 - (3.0 - h)) / 3.0;
    assert!(close(fine(&i), PI * 2.0 * h + 2.0 * cap, 1e-4), "{}", fine(&i));
    // A torus (about the y axis, its tube's middle at y = 0) cut in half by a slab
    // above that plane: the cut runs across both of its faces.
    let ring = turn(&region(&[Loop2::new(vec![Segment::circle(DVec2::new(5.0, 0.0), 2.0)])]), TAU);
    let slab = bar(DVec3::ZERO, DVec3::Y, 20.0, 0.0, 5.0);
    let i = boolean(&ring, &slab, BoolOp::Intersect).expect("intersect");
    let d = boolean(&ring, &slab, BoolOp::Subtract).expect("subtract");
    let whole = 40.0 * PI * PI;
    assert!(close(fine(&i) + fine(&d), whole, 1e-3), "{} + {}", fine(&i), fine(&d));
    assert!(close(fine(&i), 0.5 * whole, 1e-3), "{}", fine(&i));
}

#[test]
fn sphere_band_measures_true() {
    // A ball of 5 bored through by 2: the band of the sphere between the bore's rims holds
    // a point near wherever its layout is projected from, so its parameters stretch to
    // many times the radius. Tessellated on a grid over them, it came out 3e-4 small at
    // any fineness (the grid hit its point budget and widened). Ball less the bore and
    // its two caps: 4 pi 125 / 3 - pi 4 2h - 2 pi (5 - h)^2 (15 - (5 - h)) / 3, h = sqrt 21.
    let h = 21f64.sqrt();
    let b = (h / 5.0).asin();
    let band = Loop2::new(vec![
        Segment::Arc { center: DVec2::ZERO, radius: 5.0, start: -b, sweep: 2.0 * b },
        Segment::Line { a: DVec2::new(2.0, h), b: DVec2::new(2.0, -h) },
    ]);
    let s = turn(&region(&[band]), 2.0 * PI);
    let want = 4.0 * PI * 125.0 / 3.0 - PI * 8.0 * h - 2.0 * PI * (5.0 - h).powi(2) * (10.0 + h) / 3.0;
    let v = volume(&s);
    assert!(close(v, want, 1e-4), "{v} vs {want}");
    // A whole ball, too, and within the display tolerance at the default settings.
    let ball = Loop2::new(vec![
        Segment::Arc { center: DVec2::ZERO, radius: 5.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(0.0, 5.0), b: DVec2::new(0.0, -5.0) },
    ]);
    let ball = turn(&region(&[ball]), 2.0 * PI);
    assert!(close(volume(&ball), 4.0 * PI * 125.0 / 3.0, 1e-4));
    let m = tess::tessellate(&ball, &tess::TessParams::default()).expect("tess");
    let sag = m
        .triangles
        .iter()
        .map(|t| {
            5.0 - ((m.positions[t[0] as usize] + m.positions[t[1] as usize] + m.positions[t[2] as usize])
                / 3.0)
                .length()
        })
        .fold(0.0, f64::max);
    assert!(sag <= crate::tol::CHORD, "{sag}");
}

/// Exact volume and area, against closed forms to 1e-8 (as `mass`'s own tests), and the
/// tessellation's volume (watertight) to 1e-3: a tube this fine meets the tessellator's
/// cap on grid points, as in `tori`.
fn measures(s: &Solid, v: f64, a: f64) {
    let m = mass::exact_properties(s).expect("exact");
    assert!(close(m.volume, v, 1e-8), "volume {} vs {v}", m.volume);
    assert!(close(m.area, a, 1e-8), "area {} vs {a}", m.area);
    let t = volume(s);
    assert!(close(t, v, 1e-3), "tessellated volume {t} vs {v}");
}

/// The arc of the circle about (`cx`, 0) of radius `r` from the axis at (0, -h) to
/// (0, h) on the side x >= 0, closed by the axis: the apple of a spindle torus when the
/// centre is on that side, the lemon when it is across the axis.
fn axis_to_axis(cx: f64, r: f64) -> Region {
    let h = (r * r - cx * cx).sqrt();
    let a = h.atan2(-cx);
    region(&[Loop2::new(vec![
        Segment::Arc { center: DVec2::new(cx, 0.0), radius: r, start: -a, sweep: 2.0 * a },
        Segment::Line { a: DVec2::new(0.0, h), b: DVec2::new(0.0, -h) },
    ])])
}

#[test]
fn horn_torus() {
    // brep-bench's geometry/horn-torus: a circle of radius 5 touching the axis.
    // Volume 2 pi^2 R r^2 = 250 pi^2, area 4 pi^2 R r = 100 pi^2.
    let r = region(&[Loop2::new(vec![Segment::circle(DVec2::new(5.0, 0.0), 5.0)])]);
    let s = turn(&r, TAU);
    // The two halves of the tube, each pinched to the pole at the origin.
    assert_eq!(s.faces.len(), 2);
    assert!(s.faces.iter().all(|f| f.surface.is_pinched_torus()));
    assert_eq!(check::genus(&s).expect("valid"), 0);
    measures(&s, 250.0 * PI * PI, 100.0 * PI * PI);
    // Any circle start, and a partial turn (with caps touching at the pole).
    let r = region(&[Loop2::new(vec![Segment::Arc {
        center: DVec2::new(5.0, 0.0),
        radius: 5.0,
        start: 1.0,
        sweep: -TAU,
    }])]);
    let s = turn(&r, 0.5 * PI);
    measures(&s, 62.5 * PI * PI, 25.0 * PI * PI + 2.0 * 25.0 * PI);
}

#[test]
fn torus_nearly_horn() {
    // brep-bench's geometry/torus-nearly-horn: a ring torus whose hole is 0.02 across.
    let (big, small) = (5.0, 4.99);
    let r = region(&[Loop2::new(vec![Segment::circle(DVec2::new(big, 0.0), small)])]);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().all(|f| !f.surface.is_pinched_torus()));
    measures(&s, 2.0 * PI * PI * big * small * small, 4.0 * PI * PI * big * small);
}

#[test]
fn spindle_torus_apple() {
    // brep-bench's geometry/spindle-torus: middle circle 3, tube 5. The outer arc,
    // axis to axis, turned: 2 pi (75 (pi - t) + 236 / 3), area 20 pi (3 (pi - t) + 4),
    // t = acos(3 / 5).
    let t = (0.6f64).acos();
    let r = axis_to_axis(3.0, 5.0);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().all(|f| f.surface.is_pinched_torus()));
    measures(&s, TAU * (75.0 * (PI - t) + 236.0 / 3.0), 20.0 * PI * (3.0 * (PI - t) + 4.0));
    // A third of a turn: a third of the volume, the caps the disc's part x >= 0, of area
    // pi r^2 less the segment cut off, r^2 t - R sqrt(r^2 - R^2).
    let s = turn(&r, TAU / 3.0);
    let cap = 25.0 * PI - (25.0 * t - 12.0);
    measures(
        &s,
        TAU * (75.0 * (PI - t) + 236.0 / 3.0) / 3.0,
        20.0 * PI * (3.0 * (PI - t) + 4.0) / 3.0 + 2.0 * cap,
    );
}

#[test]
fn lemon() {
    // brep-bench's geometry/lemon: the segment of the disc of radius 5 about (-3, 0)
    // cut off by the axis, turned: 2 pi (236 / 3 - 75 t), area 20 pi (4 - 3 t).
    let t = (0.6f64).acos();
    let r = axis_to_axis(-3.0, 5.0);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().all(|f| matches!(f.surface, Surface::Torus { major, .. } if major == -3.0)));
    measures(&s, TAU * (236.0 / 3.0 - 75.0 * t), 20.0 * PI * (4.0 - 3.0 * t));
    let s = turn(&r, -0.5 * PI);
    let cap = 25.0 * t - 12.0;
    measures(&s, TAU * (236.0 / 3.0 - 75.0 * t) / 4.0, 5.0 * PI * (4.0 - 3.0 * t) + 2.0 * cap);
}

#[test]
fn spindle_arc_off_the_axis() {
    // A half disc of radius 1 whose centre is 0.8 from the axis, flat side in: its
    // circle crosses the axis but the arc does not reach it. Pappus: 2 pi A (0.8 + 4 /
    // (3 pi)) with A = pi / 2.
    let r = region(&[Loop2::new(vec![
        Segment::Arc { center: DVec2::new(0.8, 0.0), radius: 1.0, start: -0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(0.8, 1.0), b: DVec2::new(0.8, -1.0) },
    ])]);
    let s = turn(&r, TAU);
    assert!(s.faces.iter().any(|f| f.surface.is_pinched_torus()));
    // The arc turned (2 pi (0.8 pi + 2)) and the cylinder inside (2 pi 0.8 * 2).
    let v = TAU * 0.5 * PI * (0.8 + 4.0 / (3.0 * PI));
    measures(&s, v, TAU * (0.8 * PI + 2.0) + TAU * 1.6);
}

#[test]
fn horn_arc_through_its_pole() {
    // A half disc of a horn torus's circle, its arc passing the pole, closed by the
    // chord x = 5 from (5, -5) to (5, 5): split at the pole, the arc sweeps two pointed
    // faces. Its volume is a half of the horn torus's less... by Pappus: area 25 pi / 2,
    // centroid 5 - 20 / (3 pi) from the axis.
    let r = region(&[Loop2::new(vec![
        Segment::Arc { center: DVec2::new(5.0, 0.0), radius: 5.0, start: 0.5 * PI, sweep: PI },
        Segment::Line { a: DVec2::new(5.0, -5.0), b: DVec2::new(5.0, 5.0) },
    ])]);
    let s = turn(&r, TAU);
    assert_eq!(s.faces.iter().filter(|f| f.surface.is_pinched_torus()).count(), 2);
    let v = TAU * 12.5 * PI * (5.0 - 20.0 / (3.0 * PI));
    // The inner half of the tube turned, 2 pi r (pi R - 2 r), and the cylinder.
    measures(&s, v, TAU * 5.0 * (5.0 * PI - 10.0) + TAU * 5.0 * 10.0);
}

#[test]
fn pinched_tori_mirror_and_scale() {
    let t = (0.6f64).acos();
    let lemon = turn(&axis_to_axis(-3.0, 5.0), TAU);
    let v = TAU * (236.0 / 3.0 - 75.0 * t);
    let a = 20.0 * PI * (4.0 - 3.0 * t);
    // Mirrored and scaled, measured again.
    let m = crate::mirror::mirrored(&lemon, DVec3::new(1.0, 0.0, 0.0), DVec3::new(1.0, 1.0, 0.0))
        .expect("mirror");
    measures(&m, v, a);
    let s = crate::scale::scaled(&lemon, DVec3::ZERO, &Frame::world(), [2.0; 3]).expect("scale");
    measures(&s, 8.0 * v, 4.0 * a);
}

/// The block from `lo` to `hi`.
fn block(lo: DVec3, hi: DVec3) -> Solid {
    crate::extrude::extrude(
        &Frame::world().with_origin(DVec3::new(0.0, 0.0, lo.z)),
        &region(&[polygon(&pts(&[(lo.x, lo.y), (hi.x, lo.y), (hi.x, hi.y), (lo.x, hi.y)]))]),
        0.0,
        hi.z - lo.z,
    )
    .expect("block")
}

/// The cylinder of `radius` whose axis runs along `dir` through `centre`, 20 long.
fn rod(centre: DVec3, dir: DVec3, radius: f64) -> Solid {
    let hint = if dir.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let f = Frame::new(centre - dir * 10.0, dir, hint).expect("frame");
    let r = region(&[Loop2::new(vec![Segment::circle(DVec2::ZERO, radius)])]);
    crate::extrude::extrude(&f, &r, 0.0, 20.0).expect("rod")
}

/// The one body a boolean leaves, checked valid.
fn one(r: Result<Vec<Solid>>) -> Solid {
    let mut r = r.expect("boolean");
    assert_eq!(r.len(), 1);
    check::validate(&r[0]).expect("valid");
    r.remove(0)
}

/// Simpson's rule with `n` (even) panels.
fn simpson(f: impl Fn(f64) -> f64, a: f64, b: f64, n: usize) -> f64 {
    let h = (b - a) / n as f64;
    let inner: f64 = (1..n).map(|i| if i % 2 == 1 { 4.0 } else { 2.0 } * f(a + h * i as f64)).sum();
    h / 3.0 * (f(a) + f(b) + inner)
}

#[test]
fn pinched_tori_in_booleans() {
    use crate::boolean::{BoolOp, boolean};
    // The lemon and apple of the spindle torus with middle circle 3 and tube 5, about
    // the y axis; t = acos(3 / 5). Their poles are (0, +-4, 0).
    let t = (0.6f64).acos();
    let lemon = turn(&axis_to_axis(-3.0, 5.0), TAU);
    let (vl, al) = (TAU * (236.0 / 3.0 - 75.0 * t), 20.0 * PI * (4.0 - 3.0 * t));
    let apple = turn(&axis_to_axis(3.0, 5.0), TAU);
    let (va, aa) = (TAU * (75.0 * (PI - t) + 236.0 / 3.0), 20.0 * PI * (3.0 * (PI - t) + 4.0));
    let big = 20.0;

    // Cut across the axis through the middle: half the lemon, and a disc of radius 2.
    let half =
        one(boolean(&lemon, &block(DVec3::new(-big, 0.0, -big), DVec3::splat(big)), BoolOp::Intersect));
    measures(&half, 0.5 * vl, 0.5 * al + 4.0 * PI);
    // Cut along the axis: half the apple, and the turned disc's part x >= 0 on each side
    // of the axis, one face pinched at both poles.
    let cap = 25.0 * PI - (25.0 * t - 12.0);
    let half =
        one(boolean(&apple, &block(DVec3::new(0.0, -big, -big), DVec3::splat(big)), BoolOp::Intersect));
    measures(&half, 0.5 * va, 0.5 * aa + 2.0 * cap);

    // Drilled along the axis with radius 1, taking both poles. What the drill takes from
    // the lemon is the part within 1 of the axis: with w = rho + 3, the integral of
    // 4 pi (w - 3) sqrt(25 - w^2) from 3 to 4; from the apple, with w = rho - 3, that of
    // 4 pi (w + 3) sqrt(25 - w^2) from -3 to -2. The surface lost is the band of the
    // tube's circle (5, angle a from its centre) within 1 of the axis, 2 pi rho 5 da on
    // each side; the bore adds 2 pi times its length, 6 in the lemon, 2 sqrt(21) in the
    // apple.
    let ring = |w: f64, k: f64| {
        -(25.0 - w * w).powf(1.5) / 3.0 + k * (0.5 * w * (25.0 - w * w).sqrt() + 12.5 * (w / 5.0).asin())
    };
    let (p1, p2) = ((0.8f64).acos(), (0.6f64).acos());
    let drilled = one(boolean(&lemon, &rod(DVec3::ZERO, DVec3::Y, 1.0), BoolOp::Subtract));
    assert_eq!(check::genus(&drilled).expect("valid"), 1);
    measures(
        &drilled,
        vl - 4.0 * PI * (ring(4.0, -3.0) - ring(3.0, -3.0)),
        al - 20.0 * PI * (1.0 - 3.0 * (p2 - p1)) + TAU * 6.0,
    );
    let (q1, q2) = ((-0.6f64).acos(), (-0.4f64).acos());
    let drilled = one(boolean(&apple, &rod(DVec3::ZERO, DVec3::Y, 1.0), BoolOp::Subtract));
    assert_eq!(check::genus(&drilled).expect("valid"), 1);
    measures(
        &drilled,
        va - 4.0 * PI * (ring(-2.0, 3.0) - ring(-3.0, 3.0)),
        aa - 20.0 * PI * ((3.0 * q1 + 5.0 * q1.sin()) - (3.0 * q2 + 5.0 * q2.sin()))
            + TAU * 2.0 * 21f64.sqrt(),
    );

    // Split by the plane x = 1, along the axis but off it: traced on the lemon. The
    // section has area S, the integral over |z| <= sqrt 3 of the chord
    // 2 sqrt(25 - (sqrt(1 + z^2) + 3)^2); the part past the plane has volume the
    // integral of such sections from x = 1 to 2. Both by Simpson's rule, on
    // substitutions that leave the integrands smooth at the ends.
    let section = |x: f64, n: usize| {
        let h = (4.0 - x * x).max(0.0).sqrt();
        let chord = |z: f64| 2.0 * (25.0 - ((x * x + z * z).sqrt() + 3.0).powi(2)).max(0.0).sqrt();
        simpson(|a: f64| chord(h * a.sin()) * h * a.cos(), -0.5 * PI, 0.5 * PI, n)
    };
    let s = section(1.0, 4000);
    let beyond = simpson(|u: f64| section(2.0 - u * u, 800) * 2.0 * u, 0.0, 1.0, 800);
    let x1 = block(DVec3::splat(-big), DVec3::new(1.0, big, big));
    let near = one(boolean(&lemon, &x1, BoolOp::Intersect));
    let far = one(boolean(&lemon, &x1, BoolOp::Subtract));
    let (mn, mf) =
        (mass::exact_properties(&near).expect("exact"), mass::exact_properties(&far).expect("exact"));
    assert!(close(mf.volume, beyond, 1e-8), "{} vs {beyond}", mf.volume);
    assert!(close(mn.volume, vl - beyond, 1e-8), "{} vs {}", mn.volume, vl - beyond);
    assert!(close(mn.area + mf.area, al + 2.0 * s, 1e-8), "{} vs {}", mn.area + mf.area, al + 2.0 * s);
    assert!(close(volume(&far), beyond, 1e-3));

    // A rod through the apple's pole, across the axis: the curve runs through the pole.
    // What it takes and what it leaves make up the apple.
    let pin = rod(DVec3::new(0.0, 4.0, 0.8), DVec3::X, 0.8);
    let (kept, taken) =
        (one(boolean(&apple, &pin, BoolOp::Subtract)), one(boolean(&apple, &pin, BoolOp::Intersect)));
    let (mk, mt) =
        (mass::exact_properties(&kept).expect("exact"), mass::exact_properties(&taken).expect("exact"));
    assert!(close(mk.volume + mt.volume, va, 1e-8), "{} vs {va}", mk.volume + mt.volume);
    assert!(close(volume(&taken), mt.volume, 1e-3));

    // Two lemons, the second turned to lie along z and moved 2 along x: lemon meets
    // lemon off both axes. Union and common part make up the two, in volume and area.
    let m = Frame { origin: DVec3::new(2.0, 0.0, 0.0), x: DVec3::X, y: DVec3::Z, z: DVec3::NEG_Y };
    let other = lemon.transformed(&m);
    let u = mass::exact_properties(&one(boolean(&lemon, &other, BoolOp::Union))).expect("exact");
    let c = mass::exact_properties(&one(boolean(&lemon, &other, BoolOp::Intersect))).expect("exact");
    assert!(close(u.volume + c.volume, 2.0 * vl, 1e-8), "{} vs {}", u.volume + c.volume, 2.0 * vl);
    assert!(close(u.area + c.area, 2.0 * al, 1e-8), "{} vs {}", u.area + c.area, 2.0 * al);
}

/// Volume and area of the apple (`major` > 0) or lemon (`major` < 0) of the spindle
/// torus with middle circle `|major|` and tube `minor`, less what lies within `bore` of
/// its axis (a bore along it, or 0). In the half-plane through the axis it is the part
/// of the disc about (`major`, 0) at `rho >= bore`. With `w = rho - major` the volume is
/// 4 pi times the integral of `(w + major) sqrt(minor^2 - w^2)` from `bore - major` to
/// `minor`; the tube's area is 4 pi `minor` (`major` C + `minor` sin C) for its angles
/// up to C = acos((bore - major) / minor) each side, and the bore's 2 pi `bore` times
/// its length.
fn spindle_measures(major: f64, minor: f64, bore: f64) -> (f64, f64) {
    let g = |w: f64| {
        let root = (minor * minor - w * w).max(0.0).sqrt();
        -root.powi(3) / 3.0 + major * (0.5 * w * root + 0.5 * minor * minor * (w / minor).asin())
    };
    let volume = 4.0 * PI * (g(minor) - g(bore - major));
    let c = ((bore - major) / minor).acos();
    let area = 4.0 * PI * minor * (major * c + minor * c.sin()) + TAU * bore * 2.0 * minor * c.sin();
    (volume, area)
}

/// Area and first moment about the axis (the integral of the distance from it) of a
/// region of the half-plane through the axis bounded by straight lines and circular
/// arcs, counter-clockwise, by Green's theorem: Pappus then gives a turned region's
/// volume as 2 pi times the moment. An arc is (centre, radius, from angle, to angle).
enum Piece {
    Line(DVec2, DVec2),
    Arc(DVec2, f64, f64, f64),
}

fn region_moments(pieces: &[Piece]) -> (f64, f64) {
    let (mut area, mut moment) = (0.0, 0.0);
    for p in pieces {
        match *p {
            Piece::Line(a, b) => {
                area += 0.5 * a.perp_dot(b);
                moment += 0.5 * (a.x * a.x + a.x * b.x + b.x * b.x) / 3.0 * (b.y - a.y);
            }
            Piece::Arc(c, r, t0, t1) => {
                let point = |t: f64| (c + DVec2::from_angle(t) * r, DVec2::new(-t.sin(), t.cos()) * r);
                area += simpson(
                    |t| {
                        let (q, d) = point(t);
                        0.5 * q.perp_dot(d)
                    },
                    t0,
                    t1,
                    2000,
                );
                moment += simpson(
                    |t| {
                        let (q, d) = point(t);
                        0.5 * q.x * q.x * d.y
                    },
                    t0,
                    t1,
                    2000,
                );
            }
        }
    }
    (area, moment)
}

#[test]
fn pinched_tori_fillets_and_chamfers() {
    use crate::blend::{Blend, blend_edge, edge_near};
    use crate::boolean::{BoolOp, boolean};
    // The rim of half the lemon (tube 5 about a circle 3 across the axis), the circle of
    // radius 2 where its flat face y = 0 meets the lemon, rounded and bevelled by 0.3.
    // In the half-plane through the axis the tool takes the corner between the flat's
    // line, the lemon's arc and the round's arc (or the bevel's chord); turned, its
    // area and moment give what goes. The surfaces lost are the flat ring and the band
    // of the lemon, the one gained the round's band of torus (or the bevel's cone).
    let lemon = turn(&axis_to_axis(-3.0, 5.0), TAU);
    let half =
        one(boolean(&lemon, &block(DVec3::new(-20.0, 0.0, -20.0), DVec3::splat(20.0)), BoolOp::Intersect));
    let (v, a) = spindle_measures(-3.0, 5.0, 0.0);
    let (v, a) = (0.5 * v, 0.5 * a + 4.0 * PI);
    let rim = edge_near(&half, DVec3::new(2.0, 0.0, 0.0), 1e-6).expect("rim");
    let lemon_band = |t: f64| TAU * 5.0 * (-3.0 * t + 5.0 * t.sin());
    let centre = DVec2::new(-3.0, 0.0);
    let close7 = |got: f64, want: f64| close(got, want, 1e-7);

    let r: f64 = 0.3;
    // The round's centre is r above the flat and 5 - r from the lemon's centre.
    let c = DVec2::new(-3.0 + ((5.0 - r) * (5.0 - r) - r * r).sqrt(), r);
    let t = (c - centre).to_angle();
    let on_lemon = centre + DVec2::from_angle(t) * 5.0;
    let (from, to) = ((on_lemon - c).to_angle(), -0.5 * PI);
    let (_, moment) = region_moments(&[
        Piece::Line(DVec2::new(c.x, 0.0), DVec2::new(2.0, 0.0)),
        Piece::Arc(centre, 5.0, 0.0, t),
        Piece::Arc(c, r, from, to),
    ]);
    // Clockwise round the round, from the lemon down to the flat.
    let round = TAU * r * (c.x * (from - to) + r * (from.sin() - to.sin())).abs();
    let filleted = one(blend_edge(&half, rim, Blend::Fillet(r), 1, 0));
    let m = mass::exact_properties(&filleted).expect("exact");
    assert!(close7(m.volume, v - TAU * moment), "{} vs {}", m.volume, v - TAU * moment);
    let want = a - PI * (4.0 - c.x * c.x) - lemon_band(t) + round;
    assert!(close7(m.area, want), "{} vs {want}", m.area);
    assert!(close(volume(&filleted), m.volume, 1e-3));

    // The bevel sets back 0.3 from the edge on each face, measured straight.
    let t = 2.0 * (0.03f64).asin();
    let on_lemon = centre + DVec2::from_angle(t) * 5.0;
    let flat = DVec2::new(1.7, 0.0);
    let (_, moment) = region_moments(&[
        Piece::Line(flat, DVec2::new(2.0, 0.0)),
        Piece::Arc(centre, 5.0, 0.0, t),
        Piece::Line(on_lemon, flat),
    ]);
    let cone = PI * (on_lemon.x + flat.x) * (on_lemon - flat).length();
    let bevelled = one(blend_edge(&half, rim, Blend::Chamfer(0.3), 1, 0));
    let m = mass::exact_properties(&bevelled).expect("exact");
    assert!(close7(m.volume, v - TAU * moment), "{} vs {}", m.volume, v - TAU * moment);
    let want = a - PI * (4.0 - 1.7 * 1.7) - lemon_band(t) + cone;
    assert!(close7(m.area, want), "{} vs {want}", m.area);
}

#[test]
fn pinched_tori_offsets_and_shells() {
    use crate::boolean::{BoolOp, boolean};
    let lemon = turn(&axis_to_axis(-3.0, 5.0), TAU);
    let apple = turn(&axis_to_axis(3.0, 5.0), TAU);
    let horn = turn(&region(&[Loop2::new(vec![Segment::circle(DVec2::new(5.0, 0.0), 5.0)])]), TAU);
    let offset = |s: &Solid, d: f64| crate::offset::offset_faces(s, &vec![d; s.faces.len()]);
    let check_measures = |s: &Solid, (v, a): (f64, f64)| measures(s, v, a);

    // Every point of a tube is its radius from the tube's middle circle, so the faces
    // move onto the tube about the same circle, the pole sliding along the axis: an
    // apple or a horn grows into a larger apple, a lemon shrinks into a smaller lemon.
    check_measures(&offset(&apple, 0.5).expect("apple grown"), spindle_measures(3.0, 5.5, 0.0));
    check_measures(&offset(&horn, 0.5).expect("horn grown"), spindle_measures(5.0, 5.5, 0.0));
    check_measures(&offset(&lemon, -0.5).expect("lemon shrunk"), spindle_measures(-3.0, 4.5, 0.0));
    // Down to just above where the tips would meet; the rim's circle is then 0.5 across.
    check_measures(&offset(&lemon, -1.5).expect("lemon shrunk far"), spindle_measures(-3.0, 3.5, 0.0));
    // Clear of the poles (drilled through them) either way, the bore widening as the tube
    // shrinks.
    let drilled = one(boolean(&apple, &rod(DVec3::ZERO, DVec3::Y, 1.0), BoolOp::Subtract));
    check_measures(&offset(&drilled, 0.5).expect("grown"), spindle_measures(3.0, 5.5, 0.5));
    check_measures(&offset(&drilled, -0.5).expect("shrunk"), spindle_measures(3.0, 4.5, 1.5));
    check_measures(&offset(&drilled, -1.5).expect("shrunk far"), spindle_measures(3.0, 3.5, 2.5));

    // A sealed shell of the lemon: the lemon less the lemon shrunk by the wall.
    let shelled = crate::shell::shell(&lemon, &[], 0.5).expect("shell");
    assert_eq!(shelled.len(), 1);
    let (outer, inner) = (spindle_measures(-3.0, 5.0, 0.0), spindle_measures(-3.0, 4.5, 0.0));
    let m = mass::exact_properties(&shelled[0]).expect("exact");
    assert!(close(m.volume, outer.0 - inner.0, 1e-8), "{} vs {}", m.volume, outer.0 - inner.0);
    assert!(close(m.area, outer.1 + inner.1, 1e-8), "{} vs {}", m.area, outer.1 + inner.1);
    // And of the drilled apple: its wall 0.5 inside the tube and outside the bore.
    let shelled = crate::shell::shell(&drilled, &[], 0.5).expect("shell");
    let (outer, inner) = (spindle_measures(3.0, 5.0, 1.0), spindle_measures(3.0, 4.5, 1.5));
    let m = mass::exact_properties(&shelled[0]).expect("exact");
    assert!(close(m.volume, outer.0 - inner.0, 1e-8), "{} vs {}", m.volume, outer.0 - inner.0);
    assert!(close(m.area, outer.1 + inner.1, 1e-8), "{} vs {}", m.area, outer.1 + inner.1);

    // The other ways the pole would round over into a ball about it, a new face: an apple
    // or horn shrinking (their poles are dimples), a lemon growing (its tips are points).
    // A tube shrunk to its middle circle would leave the axis. All are refused, and so
    // are shells that need them.
    let unsupported = |r: Result<Solid>| matches!(r, Err(KernelError::Unsupported(_)));
    assert!(unsupported(offset(&apple, -0.5)));
    assert!(unsupported(offset(&horn, -0.5)));
    assert!(unsupported(offset(&lemon, 0.5)));
    assert!(unsupported(offset(&lemon, -2.0)));
    assert!(unsupported(offset(&drilled, -2.0)));
    assert!(crate::shell::shell(&apple, &[], 0.5).is_err());
}
