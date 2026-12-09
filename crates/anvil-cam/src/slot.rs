//! Slots as wide as the cutter: closed keyways and keyseats.
//!
//! A slot with round ends whose width is the end mill's diameter is cut along its centre
//! line, between the centres of its two round ends. There is no room beside the tool for
//! adaptive clearing or a separate wall pass, so the tool ramps down in a zig-zag: each
//! leg runs from one end centre to the other while descending, never more than the step
//! down and never steeper than the largest ramp angle. After the last leg reaches the
//! floor, one level pass back to the other end removes what the last ramp left. The
//! slot's width is then the cutter's own (with its runout), which is how keyseats are
//! usually cut.
//!
//! [`slot_axis`] tells whether a pocket's outline is such a slot (a stadium: every point
//! of the outline at the same distance from one segment) and returns that segment.

use crate::error::{CamError, Result, finite, non_negative, positive};
use crate::geom::{Region, seg_distance};
use crate::toolpath::{MoveKind, Toolpath};
use anvil_kernel::{Vec2, v3};
use serde::{Deserialize, Serialize};

/// Ramps longer than this many legs are refused rather than written.
pub const MAX_LEGS: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotParams {
    pub tool_diameter: f64,
    /// Height where the ramp starts: the top of the slot's walls.
    pub top: f64,
    /// The slot's floor.
    pub bottom: f64,
    /// Largest depth taken by one leg.
    pub step_down: f64,
    /// Largest ramp angle, degrees from horizontal.
    pub max_ramp_deg: f64,
    pub feed: f64,
    /// Feed for the move down to the top of the slot.
    pub plunge_feed: f64,
    /// Height above `top` where rapid moves stop and feed starts.
    pub clearance: f64,
    pub safe_z: f64,
}

impl SlotParams {
    /// Defaults for a full-width slot: a tenth of the diameter per leg, ramps no steeper
    /// than 3 degrees, 1 mm of clearance.
    pub fn new(tool_diameter: f64, top: f64, bottom: f64, feed: f64) -> SlotParams {
        SlotParams {
            tool_diameter,
            top,
            bottom,
            step_down: 0.1 * tool_diameter,
            max_ramp_deg: 3.0,
            feed,
            plunge_feed: feed * 0.3,
            clearance: 1.0,
            safe_z: top + 5.0,
        }
    }
}

/// The tool path for a slot from end centre `a` to end centre `b`.
pub fn slot(a: Vec2, b: Vec2, p: &SlotParams) -> Result<Toolpath> {
    positive("tool diameter", p.tool_diameter)?;
    positive("step down", p.step_down)?;
    positive("feed", p.feed)?;
    positive("plunge feed", p.plunge_feed)?;
    non_negative("clearance", p.clearance)?;
    finite("top", p.top)?;
    finite("bottom", p.bottom)?;
    finite("safe Z", p.safe_z)?;
    for (name, v) in [("end x", a.x), ("end y", a.y), ("end x", b.x), ("end y", b.y)] {
        finite(name, v)?;
    }
    if !(p.max_ramp_deg > 0.0 && p.max_ramp_deg <= 45.0) {
        return Err(CamError::InvalidParameter {
            name: "largest ramp angle",
            reason: format!("must be more than 0 and at most 45 degrees, got {}", p.max_ramp_deg),
        });
    }
    let depth = p.top - p.bottom;
    if depth <= 0.0 {
        return Err(CamError::InvalidParameter {
            name: "bottom",
            reason: "the slot's floor must be below its top".into(),
        });
    }
    if p.safe_z < p.top + p.clearance {
        return Err(CamError::InvalidParameter {
            name: "safe Z",
            reason: "must be at or above the top of the slot plus the clearance".into(),
        });
    }
    let length = a.distance(b);
    if length < 1e-6 {
        return Err(CamError::Unreachable(
            "the slot is no longer than the cutter is wide, so there is nothing to ramp along; \
             drill or plunge it instead"
                .into(),
        ));
    }
    let by_step = depth / p.step_down;
    let by_angle = depth / (length * p.max_ramp_deg.to_radians().tan());
    let legs_f = by_step.max(by_angle).ceil().max(1.0);
    if legs_f > MAX_LEGS as f64 {
        return Err(CamError::LimitExceeded(format!(
            "the ramp would need {legs_f:.0} legs; allow a steeper ramp or a larger step down"
        )));
    }
    let legs = legs_f as usize;
    let dz = depth / legs as f64;
    let mut tp = Toolpath::new();
    tp.start = Some(v3(a.x, a.y, p.safe_z));
    tp.rapid(v3(a.x, a.y, p.safe_z));
    tp.rapid(v3(a.x, a.y, p.top + p.clearance));
    tp.line(v3(a.x, a.y, p.top), MoveKind::Entry, p.plunge_feed);
    let mut at_a = true;
    for k in 1..=legs {
        let to = if at_a { b } else { a };
        let z = if k == legs { p.bottom } else { p.top - dz * k as f64 };
        tp.line(v3(to.x, to.y, z), MoveKind::Cut, p.feed);
        at_a = !at_a;
    }
    // Level pass back along the floor, under the last ramp.
    let to = if at_a { b } else { a };
    tp.line(v3(to.x, to.y, p.bottom), MoveKind::Cut, p.feed);
    tp.line(v3(to.x, to.y, p.top + p.clearance), MoveKind::Retract, p.feed);
    tp.rapid(v3(to.x, to.y, p.safe_z));
    Ok(tp)
}

/// If `region` is a slot with round ends (no islands, every outline vertex within `tol`
/// of one distance from a segment), the segment's ends (the centres of the round ends)
/// and the slot's width. Faceted outlines qualify, since their vertices lie on the true
/// outline even where none falls on the tip of a round end.
///
/// The slot's direction is its longest edge (one of its straight sides), its centre line
/// lies midway between the sides, and each end's centre is fitted on that line to the
/// vertices of its round end. The longest edge must be as long as the straight part, so a
/// circle, or a slot so short that a round end's facet is longer than its straight
/// sides, is not recognised.
pub fn slot_axis(region: &Region, tol: f64) -> Option<(Vec2, Vec2, f64)> {
    if !region.islands.is_empty() || !(tol.is_finite() && tol >= 0.0) {
        return None;
    }
    let pts = &region.outer;
    let n = pts.len();
    if n < 6 {
        return None;
    }
    let (i, len) =
        (0..n).map(|i| (i, pts[i].distance(pts[(i + 1) % n]))).max_by(|x, y| x.1.total_cmp(&y.1))?;
    if len < 1e-9 {
        return None;
    }
    let o = pts[i];
    let u = (pts[(i + 1) % n] - o) / len;
    let side = |p: Vec2| u.cross(p - o);
    let (lo, hi) =
        pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| (l.min(side(*p)), h.max(side(*p))));
    let half = 0.5 * (hi - lo);
    if half < 1e-9 {
        return None;
    }
    let mid = 0.5 * (hi + lo);
    let along = |p: Vec2| u.dot(p - o);
    let (tmin, tmax) =
        pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| (l.min(along(*p)), h.max(along(*p))));
    let tmid = 0.5 * (tmin + tmax);
    // Each round end's centre on the centre line, from the vertices of its arc (those
    // clear of the straight sides): (t - c)^2 + s^2 = half^2.
    let (mut sum_a, mut n_a, mut sum_b, mut n_b) = (0.0, 0usize, 0.0, 0usize);
    for p in pts {
        let s = side(*p) - mid;
        if s.abs() >= half - tol.max(1e-9) {
            continue;
        }
        let reach = (half * half - s * s).max(0.0).sqrt();
        let t = along(*p);
        if t < tmid {
            sum_a += t + reach;
            n_a += 1;
        } else {
            sum_b += t - reach;
            n_b += 1;
        }
    }
    if n_a == 0 || n_b == 0 {
        return None;
    }
    let (ta, tb) = (sum_a / n_a as f64, sum_b / n_b as f64);
    // The longest edge is a straight side only if it is as long as the fitted straight
    // part; on a circle or a slot shorter than a facet, it is a facet of a round end.
    if tb - ta <= tol || (len - (tb - ta)).abs() > tol {
        return None;
    }
    let base = o + u.perp() * mid;
    let (a, b) = (base + u * ta, base + u * tb);
    pts.iter().all(|p| (seg_distance(*p, a, b) - half).abs() <= tol).then_some((a, b, 2.0 * half))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::circle_points;
    use crate::toolpath::{Item, Motion};
    use anvil_kernel::v2;

    fn cuts(tp: &Toolpath) -> Vec<(Vec2, f64, MoveKind)> {
        tp.items
            .iter()
            .filter_map(|it| match it {
                Item::Move(m) => {
                    assert_eq!(m.motion, Motion::Line);
                    Some((v2(m.to.x, m.to.y), m.to.z, m.kind))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn zig_zag_ramp_to_the_floor_then_a_level_pass() {
        let (a, b) = (v2(0.0, 0.0), v2(50.0, 0.0));
        let mut p = SlotParams::new(9.5, 0.0, -7.0, 300.0);
        p.step_down = 1.0;
        let tp = slot(a, b, &p).unwrap();
        let m = cuts(&tp);
        // Rapid down, feed to the top, 7 legs of 1 mm, one level pass, retract, rapid up.
        assert_eq!(m.len(), 2 + 1 + 7 + 1 + 2);
        assert_eq!(m[1], (a, 1.0, MoveKind::Rapid));
        assert_eq!(m[2], (a, 0.0, MoveKind::Entry));
        for k in 1..=7 {
            let (to, z, kind) = m[2 + k];
            assert_eq!(to, if k % 2 == 1 { b } else { a });
            assert!((z + k as f64).abs() < 1e-12, "leg {k}: {z}");
            assert_eq!(kind, MoveKind::Cut);
        }
        // The last leg ended at b; the level pass goes back to a at the floor.
        assert_eq!(m[10], (a, -7.0, MoveKind::Cut));
        assert_eq!(m[11], (a, 1.0, MoveKind::Retract));
        assert_eq!(m[12], (a, p.safe_z, MoveKind::Rapid));
    }

    #[test]
    fn short_slots_take_more_legs_to_keep_the_ramp_shallow() {
        let mut p = SlotParams::new(9.5, 0.0, -7.0, 300.0);
        p.step_down = 1.0;
        let tp = slot(v2(0.0, 0.0), v2(5.0, 0.0), &p).unwrap();
        // 7 mm at no more than 3 degrees over 5 mm legs: ceil(7 / (5 tan 3)) = 27 legs.
        let legs = cuts(&tp).iter().filter(|m| m.2 == MoveKind::Cut).count() - 1;
        assert_eq!(legs, 27);
        let first_leg_drop = -cuts(&tp)[3].1;
        assert!(first_leg_drop / 5.0 <= 3f64.to_radians().tan() + 1e-12);
    }

    #[test]
    fn bad_slots_are_errors() {
        let p = SlotParams::new(9.5, 0.0, -7.0, 300.0);
        assert!(matches!(slot(v2(1.0, 1.0), v2(1.0, 1.0), &p), Err(CamError::Unreachable(_))));
        let mut q = p.clone();
        q.bottom = 0.0;
        assert!(slot(v2(0.0, 0.0), v2(10.0, 0.0), &q).is_err());
        let mut q = p.clone();
        q.max_ramp_deg = 0.0;
        assert!(slot(v2(0.0, 0.0), v2(10.0, 0.0), &q).is_err());
        let mut q = p.clone();
        q.safe_z = 0.5;
        assert!(slot(v2(0.0, 0.0), v2(10.0, 0.0), &q).is_err());
        let mut q = p;
        q.feed = f64::NAN;
        assert!(slot(v2(0.0, 0.0), v2(10.0, 0.0), &q).is_err());
    }

    /// A stadium: the segment `a`-`b` grown by `half`, its round ends faceted.
    fn stadium(a: Vec2, b: Vec2, half: f64) -> Vec<Vec2> {
        let u = (b - a) / a.distance(b);
        let n = u.perp();
        let ang = n.y.atan2(n.x);
        let mut pts = Vec::new();
        // Round end at b from +n round to -n, then at a from -n round to +n.
        for (c, start) in [(b, ang - std::f64::consts::PI), (a, ang)] {
            for k in 0..=32 {
                let t = start + std::f64::consts::PI * k as f64 / 32.0;
                pts.push(c + v2(t.cos(), t.sin()) * half);
            }
        }
        pts
    }

    #[test]
    fn slot_outlines_are_recognised_and_others_are_not() {
        let (a, b) = (v2(10.0, 5.0), v2(40.0, 25.0));
        let r = Region::new(stadium(a, b, 4.75), vec![]).unwrap();
        let (ga, gb, w) = slot_axis(&r, 1e-6).unwrap();
        let ((ea, eb), (fa, fb)) = ((ga, gb), (a, b));
        // Either direction is the same slot.
        let same = (ea.distance(fa) < 1e-9 && eb.distance(fb) < 1e-9)
            || (ea.distance(fb) < 1e-9 && eb.distance(fa) < 1e-9);
        assert!(same, "{ga:?} {gb:?}");
        assert!((w - 9.5).abs() < 1e-9);

        assert_eq!(slot_axis(&Region::rectangle(v2(0.0, 0.0), v2(50.0, 9.5)).unwrap(), 0.01), None);
        assert_eq!(slot_axis(&Region::circle(v2(0.0, 0.0), 5.0, 64).unwrap(), 0.01), None);
        let with_island =
            Region::new(stadium(a, b, 4.75), vec![circle_points(v2(25.0, 15.0), 1.0, 16)]).unwrap();
        assert_eq!(slot_axis(&with_island, 0.01), None);
    }
}
