//! Trim, Extend and Split on ellipses, and lines and arcs cut by ellipses and splines
//! (`docs/re/sketch-entities.md`, "Editing tools (#214)", testable statements 40 on).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use anvil_kernel::{v2, Vec2};
use anvil_sketch::tools::TrimOptions;
use anvil_sketch::{Constraint, EntityId, Geom, Sketch, SketchError};
use std::f64::consts::PI;

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn close(a: Vec2, b: Vec2) -> bool {
    a.distance(b) < 1e-9
}

fn ends(s: &Sketch, e: EntityId) -> (Vec2, Vec2) {
    let [a, b] = s.entities[e].ends().expect("an open entity");
    (s.pos(a), s.pos(b))
}

fn line(s: &mut Sketch, a: Vec2, b: Vec2) -> EntityId {
    let (p, q) = (s.add_point(a), s.add_point(b));
    s.add_line(p, q)
}

/// The upper half of the 30 by 20 ellipse about the origin, from (30, 0) to (−30, 0).
fn upper_half(s: &mut Sketch) -> EntityId {
    s.add_elliptic_arc(v2(0.0, 0.0), 30.0, 20.0, 0.0, v2(1.0, 0.0), v2(-1.0, 0.0)).unwrap().ellipse
}

/// Statement 40. The line x = 15 crosses the 30 by 20 ellipse at (15, ±10√3). Trimming
/// the ellipse at (30, 0) leaves the partial ellipse from (15, 10√3) round through
/// (−30, 0) to (15, −10√3), its ends held on the line; trimming the line's two ends
/// outside it then closes a profile of area 400π + 150√3.
#[test]
fn trim_a_whole_ellipse_to_a_partial_one() {
    let mut s = Sketch::new();
    let ids = s.add_ellipse_sized(v2(0.0, 0.0), 30.0, 20.0, 0.0).unwrap();
    let l = line(&mut s, v2(15.0, -30.0), v2(15.0, 30.0));
    let y = 10.0 * 3f64.sqrt();
    let r = s.trim_at(ids.ellipse, v2(30.0, 0.0), TrimOptions::default()).unwrap();
    assert_eq!(r.kept, vec![ids.ellipse]);
    let Geom::EllipseArc { c, axis1, axis2, a, b } = s.entities[ids.ellipse].geom else {
        panic!("not partial")
    };
    assert_eq!((c, axis1, axis2), (ids.center, ids.axis1, ids.axis2));
    assert!(close(s.pos(a), v2(15.0, y)) && close(s.pos(b), v2(15.0, -y)), "{:?} {:?}", s.pos(a), s.pos(b));
    assert!(s.constraints.contains(&Constraint::PointOnLine { p: a, line: l }));
    assert!(s.constraints.contains(&Constraint::PointOnLine { p: b, line: l }));
    assert_eq!(s.entities.len(), 2);
    for pick in [v2(15.0, 28.0), v2(15.0, -28.0)] {
        let l = s.pick_entity(pick, 1.0).unwrap();
        s.trim_at(l, pick, TrimOptions::default()).unwrap();
    }
    assert_eq!(s.entities.len(), 2);
    // The line now ends at the points that were held on it, so those relations went.
    assert!(
        !s.constraints.iter().any(|c| matches!(c, Constraint::PointOnLine { .. })),
        "{:?}",
        s.constraints
    );
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    let p = s.profiles().unwrap();
    assert_eq!(p.len(), 1);
    assert!(near(p[0].area(), 400.0 * PI + 150.0 * 3f64.sqrt(), 1e-6), "{}", p[0].area());
    // Saved and reopened, the sketch is the same.
    let back: Sketch = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);
}

/// A whole ellipse crossed once, or not at all, cannot become a partial ellipse; one that
/// nothing crosses is deleted, as a circle is.
#[test]
fn trim_a_whole_ellipse_needs_two_cuts() {
    let mut s = Sketch::new();
    let ids = s.add_ellipse_sized(v2(0.0, 0.0), 30.0, 20.0, 0.0).unwrap();
    let before = s.clone();
    // y = 20 touches the ellipse at one point only.
    line(&mut s, v2(-10.0, 20.0), v2(10.0, 20.0));
    let touched = s.clone();
    assert_eq!(
        s.trim_at(ids.ellipse, v2(0.0, -20.0), TrimOptions::default()).unwrap_err(),
        SketchError::NoIntersection
    );
    assert_eq!(s, touched);
    let mut lone = before;
    let r = lone.trim_at(ids.ellipse, v2(30.0, 0.0), TrimOptions::default()).unwrap();
    assert!(r.kept.is_empty() && lone.entities.is_empty());
    // Its centre and axis points went with it; only the origin is left.
    assert_eq!(lone.points.len(), 1);
}

/// Statement 41. Trimming the middle of the upper half ellipse between x = −10 and x = 10
/// (pick at (0, 20)) leaves two partial ellipses on the same centre and axis points,
/// (30, 0) to (10, 40√2/3) and (−10, 40√2/3) to (−30, 0).
#[test]
fn trim_the_middle_of_a_partial_ellipse() {
    let mut s = Sketch::new();
    let e = upper_half(&mut s);
    line(&mut s, v2(-10.0, -5.0), v2(-10.0, 30.0));
    line(&mut s, v2(10.0, -5.0), v2(10.0, 30.0));
    let y = 40.0 * 2f64.sqrt() / 3.0;
    let r = s.trim_at(e, v2(0.0, 20.0), TrimOptions::default()).unwrap();
    assert_eq!(r.kept.len(), 2);
    assert_eq!(s.entities.len(), 4);
    let (k0, k1) = (r.kept[0], r.kept[1]);
    let (a0, b0) = ends(&s, k0);
    let (a1, b1) = ends(&s, k1);
    assert!(close(a0, v2(30.0, 0.0)) && close(b0, v2(10.0, y)), "{a0:?} {b0:?}");
    assert!(close(a1, v2(-10.0, y)) && close(b1, v2(-30.0, 0.0)), "{a1:?} {b1:?}");
    let axes = |e: EntityId| match s.entities[e].geom {
        Geom::EllipseArc { c, axis1, axis2, .. } => (c, axis1, axis2),
        _ => panic!("not a partial ellipse"),
    };
    assert_eq!(axes(k0), axes(k1));
    assert!(s.solve().converged);
    assert!(close(ends(&s, k0).1, v2(10.0, y)) && close(ends(&s, k1).0, v2(-10.0, y)));
}

/// Statement 42. Trim away inside with boundaries x = −10 and x = 10 on the upper half
/// ellipse leaves two pieces; outside leaves one, from (10, 40√2/3) to (−10, 40√2/3).
#[test]
fn trim_away_on_a_partial_ellipse() {
    let y = 40.0 * 2f64.sqrt() / 3.0;
    for inside in [true, false] {
        let mut s = Sketch::new();
        let e = upper_half(&mut s);
        let b1 = line(&mut s, v2(-10.0, -5.0), v2(-10.0, 30.0));
        let b2 = line(&mut s, v2(10.0, -5.0), v2(10.0, 30.0));
        let r = s.trim_away([b1, b2], &[e], inside).unwrap();
        if inside {
            assert_eq!(r.kept.len(), 2);
            assert!(close(ends(&s, r.kept[0]).1, v2(10.0, y)) && close(ends(&s, r.kept[1]).0, v2(-10.0, y)));
        } else {
            assert_eq!(r.kept.len(), 1);
            let (a, b) = ends(&s, r.kept[0]);
            assert!(close(a, v2(10.0, y)) && close(b, v2(-10.0, y)), "{a:?} {b:?}");
            // The old ends went: centre, two axis points, two ends, four line ends and the
            // origin.
            assert_eq!(s.points.len(), 10);
        }
    }
}

/// Statement 43. Split the upper half ellipse at (0, 20): two partial ellipses sharing the
/// split point and the axis points. Deleting the split point joins them again.
#[test]
fn split_and_join_a_partial_ellipse() {
    let mut s = Sketch::new();
    let e = upper_half(&mut s);
    let before = s.clone();
    let (p, piece) = s.split_at(e, v2(0.5, 25.0)).unwrap();
    // The split point is on the ellipse, at the point nearest the pick.
    let el = anvil_sketch::ellipse::of(&s, e).unwrap().0;
    assert!(el.residual(s.pos(p)).abs() < 1e-9);
    assert!(near(el.distance(v2(0.5, 25.0), 0.0, PI), s.pos(p).distance(v2(0.5, 25.0)), 1e-9));
    assert_eq!(s.entities.len(), 2);
    assert_eq!(ends(&s, e).1, s.pos(p));
    assert_eq!(ends(&s, piece).0, s.pos(p));
    assert!(s.can_join_at(p));
    let (joined, _) = s.join_at(p).unwrap();
    assert_eq!(joined, e);
    assert_eq!(s, before);
    // At an end there is nothing to split.
    assert_eq!(s.split_at(e, v2(30.0, 0.0)).unwrap_err(), SketchError::Degenerate);
}

/// Statement 44. A whole ellipse split at (30, 0) and (−30, 0) is two halves, upper (from
/// the first point counter-clockwise) and lower; deleting a split point gives back the
/// whole ellipse.
#[test]
fn split_and_join_a_whole_ellipse() {
    let mut s = Sketch::new();
    let ids = s.add_ellipse_sized(v2(0.0, 0.0), 30.0, 20.0, 0.0).unwrap();
    let before = s.clone();
    assert!(s.split_at(ids.ellipse, v2(30.0, 0.0)).is_err());
    let (a, b, piece) = s.split_closed(ids.ellipse, v2(31.0, 0.0), v2(-29.0, 0.0)).unwrap();
    assert!(close(s.pos(a), v2(30.0, 0.0)) && close(s.pos(b), v2(-30.0, 0.0)));
    assert!(matches!(s.entities[ids.ellipse].geom, Geom::EllipseArc { .. }));
    let (pa, pb) = ends(&s, piece);
    assert!(close(pa, v2(-30.0, 0.0)) && close(pb, v2(30.0, 0.0)));
    // A centre, two axis points (one freedom less, kept square) and two ends on it.
    assert!(s.solve().converged && s.solve().dof == 7, "{:?}", s.solve());
    // Deleting either split point joins the halves, whose other ends meet: the whole
    // ellipse again, as for a circle.
    let (joined, _) = s.join_at(b).unwrap();
    assert_eq!(joined, ids.ellipse);
    assert_eq!(s, before);
}

/// Statement 45. The quarter ellipse from (30, 0) to (0, 20) extended at its second end
/// towards x = −15 reaches (−15, 10√3), and its end is held on the line.
#[test]
fn extend_a_partial_ellipse() {
    let mut s = Sketch::new();
    let e = s.add_elliptic_arc(v2(0.0, 0.0), 30.0, 20.0, 0.0, v2(1.0, 0.0), v2(0.0, 1.0)).unwrap().ellipse;
    let l = line(&mut s, v2(-15.0, -40.0), v2(-15.0, 40.0));
    let (p, _) = s.extend(e, v2(2.0, 19.9)).unwrap();
    assert!(close(s.pos(p), v2(-15.0, 10.0 * 3f64.sqrt())), "{:?}", s.pos(p));
    assert!(s.constraints.contains(&Constraint::PointOnLine { p, line: l }));
    assert!(close(ends(&s, e).0, v2(30.0, 0.0)));
    // A whole ellipse has no end to extend.
    let w = s.add_ellipse_sized(v2(100.0, 0.0), 10.0, 5.0, 0.0).unwrap().ellipse;
    assert!(s.extend(w, v2(110.0, 0.0)).is_err());
}

/// Statement 46. A line from (0, 5) to (10, 5) extended to the 30 by 20 ellipse reaches
/// (15√15 / 2, 5), held on the ellipse.
#[test]
fn extend_a_line_to_an_ellipse() {
    let mut s = Sketch::new();
    let ids = s.add_ellipse_sized(v2(0.0, 0.0), 30.0, 20.0, 0.0).unwrap();
    let l = line(&mut s, v2(0.0, 5.0), v2(10.0, 5.0));
    let (p, _) = s.extend(l, v2(9.0, 5.0)).unwrap();
    assert!(close(s.pos(p), v2(7.5 * 15f64.sqrt(), 5.0)), "{:?}", s.pos(p));
    assert!(s.constraints.contains(&Constraint::PointOnCircle { p, entity: ids.ellipse }));
    assert!(s.solve().converged);
    assert!(close(s.pos(p), v2(7.5 * 15f64.sqrt(), 5.0)));
}

/// Statement 47. Corner trim of the quarter ellipse (30, 0)–(0, 20) and the line
/// (−40, 10)–(−20, 10): the ellipse runs on to the line and the line is cut back, meeting
/// at (−15√3, 10).
#[test]
fn corner_trim_a_partial_ellipse_and_a_line() {
    let mut s = Sketch::new();
    let e = s.add_elliptic_arc(v2(0.0, 0.0), 30.0, 20.0, 0.0, v2(1.0, 0.0), v2(0.0, 1.0)).unwrap().ellipse;
    let l = line(&mut s, v2(-40.0, 10.0), v2(-20.0, 10.0));
    let (x, _) = s.trim_corner(e, v2(25.0, 10.0), l, v2(-38.0, 10.0)).unwrap();
    let want = v2(-15.0 * 3f64.sqrt(), 10.0);
    assert!(close(s.pos(x), want), "{:?}", s.pos(x));
    assert!(
        close(ends(&s, e).1, want) && close(ends(&s, l).0, v2(-40.0, 10.0)) && close(ends(&s, l).1, want)
    );
}

/// Statement 48. The line y = 15 from x = −10 to 60 crosses the control point spline on
/// (0, 0), (0, 30), (40, 30), (40, 0) where t = (1 ± 1/√3)/2, x = 40 t² (3 − 2 t).
/// Trimming its middle leaves two lines ending on the spline, held there.
#[test]
fn trim_a_line_crossing_a_spline() {
    let mut s = Sketch::new();
    let sp = s.add_control_spline(&[v2(0.0, 0.0), v2(0.0, 30.0), v2(40.0, 30.0), v2(40.0, 0.0)]).unwrap();
    let l = line(&mut s, v2(-10.0, 15.0), v2(60.0, 15.0));
    let x = |t: f64| 40.0 * t * t * (3.0 - 2.0 * t);
    let r = 1.0 / 3f64.sqrt();
    let (x1, x2) = (x(0.5 * (1.0 - r)), x(0.5 * (1.0 + r)));
    let t = s.trim_at(l, v2(20.0, 15.0), TrimOptions::default()).unwrap();
    assert_eq!(t.kept.len(), 2);
    assert_eq!(s.entities.len(), 3);
    assert_eq!(ends(&s, t.kept[0]), (v2(-10.0, 15.0), ends(&s, t.kept[0]).1));
    assert!(close(ends(&s, t.kept[0]).1, v2(x1, 15.0)) && close(ends(&s, t.kept[1]).0, v2(x2, 15.0)));
    let [_, p] = s.entities[t.kept[0]].ends().unwrap();
    assert!(s.constraints.contains(&Constraint::PointOnCircle { p, entity: sp }));
    assert!(s.solve().converged);
    assert!(close(ends(&s, t.kept[0]).1, v2(x1, 15.0)));
    // The spline itself is not trimmed yet.
    let e = s.trim_at(sp, v2(20.0, 22.5), TrimOptions::default()).unwrap_err();
    assert_eq!(e.to_string(), "this tool does not work on splines yet");
    assert_eq!(s.extend(sp, v2(40.0, 0.0)).unwrap_err().to_string(), "a spline cannot be extended");
}

/// Statement 49. A circle of radius 25 about the centre of the 30 by 20 ellipse crosses it
/// where x² = 405 and y² = 220. Trimming the circle at (25, 0) cuts it back to the two
/// crossings either side of the pick, leaving the arc from (√405, √220) round through
/// (−25, 0) to (√405, −√220).
#[test]
fn trim_a_circle_crossed_by_an_ellipse() {
    let mut s = Sketch::new();
    s.add_ellipse_sized(v2(0.0, 0.0), 30.0, 20.0, 0.0).unwrap();
    let o = s.add_point(v2(0.0, 0.0));
    let c = s.add_circle(o, 25.0);
    s.trim_at(c, v2(25.0, 0.0), TrimOptions::default()).unwrap();
    let (a, b) = ends(&s, c);
    let (x, y) = (405f64.sqrt(), 220f64.sqrt());
    assert!(close(a, v2(x, y)) && close(b, v2(x, -y)), "{a:?} {b:?}");
}
