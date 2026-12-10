//! Drilling cycles from recognised holes.
//!
//! Holes with the same diameter, top and depth share one cycle, visited in
//! nearest-neighbour order. By default the cycle follows common shop practice: straight
//! drilling to three diameters deep, chip-breaking pecks to six, full-retract pecks
//! beyond, with one diameter per peck. The parameters may choose the cycle and the peck
//! instead, and [`pecking_for`] gives the starting choice for a material: gummy and
//! work-hardening metals (stainless steels, titanium) pack their chips into the flutes,
//! so past three diameters they peck a quarter of a diameter at a time with a full
//! retract that clears the chips and lets coolant reach the point. Through holes are drilled past the bottom by the drill point
//! plus 1 mm so the full diameter breaks through; blind holes are drilled to full
//! diameter at the recognised depth, so the point goes deeper by its own length (an
//! error is returned if that would break out of the part, and the simulator reports it
//! as a gouge if the model has a flat-bottomed hole).
//!
//! A spot drill starts each hole first, so the drill does not walk on a rough or curved
//! surface: [`spot_holes`] cuts a cone at the hole's top. The plan spots to a cone a
//! little smaller than the drill ([`spot_diameter`]): the drill's lips meet the cone's
//! rim and centre on it, and no chamfer is cut that the part does not have.
//!
//! A drill makes a hole its own size. It must be within 0.05 mm of the hole, unless the
//! parameters allow it to be smaller by a stated amount: a shop drilling a 0.51 in hole
//! with a 1/2 in drill, to ream or accept later, asks for that undersize on purpose. A
//! drill larger than the hole is always refused, since it would cut into the part.

use crate::error::{CamError, Result, finite, positive};
use crate::features::HoleFeature;
use crate::tool::{MaterialGroup, Tool};
use crate::toolpath::{CycleKind, DrillCycle};
use anvil_kernel::Vec2;
use serde::{Deserialize, Serialize};

/// How far any drill may differ from the hole it makes (mm).
pub const DRILL_FIT: f64 = 0.05;

/// The shortest peck allowed (mm). Shorter pecks take thousands of strokes per hole.
pub const MIN_PECK: f64 = 0.1;

/// How a drill clears its chips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pecking {
    /// Straight to three diameters deep, chip-breaking pecks to six, full-retract pecks
    /// beyond.
    #[default]
    ByDepth,
    /// Straight to three diameters deep, full-retract pecks beyond. For materials whose
    /// chips pack into the flutes.
    ByDepthFullRetract,
    /// Straight to depth (G81 style).
    Straight,
    /// A short retract after each peck to break the chip (G73 style).
    ChipBreak,
    /// Out to the retract plane after each peck to clear the chips (G83 style).
    FullRetract,
}

/// The starting pecking style and peck depth (mm, zero for one diameter) for drilling
/// `material` with a drill of `diameter`.
pub fn pecking_for(material: MaterialGroup, diameter: f64) -> (Pecking, f64) {
    match material {
        MaterialGroup::Stainless | MaterialGroup::Titanium => {
            (Pecking::ByDepthFullRetract, (0.25 * diameter).max(MIN_PECK))
        }
        _ => (Pecking::ByDepth, 0.0),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrillParams {
    /// Feed, mm/min.
    pub feed: f64,
    /// Height of the retract plane above each hole's top.
    pub r_clearance: f64,
    /// Height for moves between holes.
    pub safe_z: f64,
    /// Extra depth past the bottom of through holes, besides the drill point.
    pub breakthrough: f64,
    /// How much smaller than the holes the drill may be, beyond the 0.05 mm any drill may
    /// differ by (mm). Zero unless an undersize hole is wanted.
    #[serde(default)]
    pub max_undersize: f64,
    /// How the drill clears its chips.
    #[serde(default)]
    pub pecking: Pecking,
    /// Depth of each peck (mm); zero for one drill diameter. At least [`MIN_PECK`] otherwise.
    #[serde(default)]
    pub peck: f64,
}

impl DrillParams {
    pub fn new(feed: f64, safe_z: f64) -> DrillParams {
        DrillParams {
            feed,
            r_clearance: 2.0,
            safe_z,
            breakthrough: 1.0,
            max_undersize: 0.0,
            pecking: Pecking::ByDepth,
            peck: 0.0,
        }
    }
}

/// A drilling cycle per group of like holes. Fails if the tool is not a drill, if it is
/// more than 0.05 mm larger than a hole or more than 0.05 mm plus `max_undersize`
/// smaller, or if `part_bottom` (the
/// lowest point of the part) would be broken through by a blind hole's drill point.
pub fn drill_holes(
    holes: &[HoleFeature],
    tool: &Tool,
    p: &DrillParams,
    part_bottom: f64,
) -> Result<Vec<DrillCycle>> {
    tool.validate()?;
    if !tool.is_drill() {
        return Err(CamError::InvalidParameter { name: "tool", reason: "drilling needs a drill".into() });
    }
    positive("feed", p.feed)?;
    positive("retract clearance", p.r_clearance)?;
    finite("safe Z", p.safe_z)?;
    crate::error::non_negative("breakthrough", p.breakthrough)?;
    crate::error::non_negative("largest undersize", p.max_undersize)?;
    crate::error::non_negative("peck", p.peck)?;
    if p.peck > 0.0 && p.peck < MIN_PECK {
        return Err(CamError::InvalidParameter {
            name: "peck",
            reason: format!("must be zero (one drill diameter) or at least {MIN_PECK} mm"),
        });
    }
    let mut groups: Vec<(f64, f64, bool, Vec<Vec2>)> = Vec::new();
    for h in holes {
        if tool.diameter > h.diameter + DRILL_FIT {
            return Err(CamError::InvalidParameter {
                name: "tool",
                reason: format!(
                    "a {:.2} mm drill is larger than the {:.2} mm hole and would cut into the part",
                    tool.diameter, h.diameter
                ),
            });
        }
        if tool.diameter < h.diameter - DRILL_FIT - p.max_undersize {
            return Err(CamError::InvalidParameter {
                name: "tool",
                reason: format!(
                    "a {:.2} mm drill is {:.2} mm under the {:.2} mm hole; allow that undersize \
                     to drill it anyway, or choose a drill of the hole's size",
                    tool.diameter,
                    h.diameter - tool.diameter,
                    h.diameter
                ),
            });
        }
        if h.top + p.r_clearance > p.safe_z {
            return Err(CamError::InvalidParameter {
                name: "safe Z",
                reason: "must be above the retract plane".into(),
            });
        }
        // The cycle's Z is the tip: full diameter reaches the bottom of the cylinder.
        let z = if h.through {
            h.bottom - tool.point_length() - p.breakthrough
        } else {
            h.bottom - tool.point_length()
        };
        if !h.through && z <= part_bottom + 0.2 {
            return Err(CamError::InvalidGeometry(format!(
                "the drill point would break through the part under the blind hole at ({:.2}, {:.2})",
                h.center.x, h.center.y
            )));
        }
        if (h.top - z) > tool.flute_length {
            return Err(CamError::Unreachable(format!(
                "the hole at ({:.2}, {:.2}) is deeper than the drill's flutes",
                h.center.x, h.center.y
            )));
        }
        match groups
            .iter_mut()
            .find(|g| (g.0 - h.top).abs() < 1e-6 && (g.1 - z).abs() < 1e-6 && g.2 == h.through)
        {
            Some(g) => g.3.push(h.center),
            None => groups.push((h.top, z, h.through, vec![h.center])),
        }
    }
    let d = tool.diameter;
    let peck = if p.peck > 0.0 { p.peck } else { d };
    let mut out = Vec::new();
    for (top, z, _, pts) in groups {
        let depth = top - z;
        let kind = match p.pecking {
            Pecking::ByDepth if depth <= 3.0 * d => CycleKind::Drill,
            Pecking::ByDepth if depth <= 6.0 * d => CycleKind::ChipBreak { peck },
            Pecking::ByDepth => CycleKind::Peck { peck },
            Pecking::ByDepthFullRetract if depth <= 3.0 * d => CycleKind::Drill,
            Pecking::ByDepthFullRetract => CycleKind::Peck { peck },
            Pecking::Straight => CycleKind::Drill,
            Pecking::ChipBreak => CycleKind::ChipBreak { peck },
            Pecking::FullRetract => CycleKind::Peck { peck },
        };
        out.push(DrillCycle {
            kind,
            points: nearest_order(pts),
            top,
            r_plane: top + p.r_clearance,
            z,
            clearance: p.safe_z,
            feed: p.feed,
        });
    }
    Ok(out)
}

/// Parameters of a spot drilling operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpotParams {
    /// Feed, mm/min.
    pub feed: f64,
    /// Height of the retract plane above each hole's top.
    pub r_clearance: f64,
    /// Height for moves between holes.
    pub safe_z: f64,
    /// Diameter of the cone at the hole's top (mm). No larger than the holes.
    pub diameter: f64,
}

impl SpotParams {
    pub fn new(feed: f64, safe_z: f64, diameter: f64) -> SpotParams {
        SpotParams { feed, r_clearance: 2.0, safe_z, diameter }
    }
}

/// The spot diameter for a hole drilled with a drill of `drill_diameter`: nine tenths of
/// it, and at least 0.2 mm under it, but never under half of it.
pub fn spot_diameter(drill_diameter: f64) -> f64 {
    (0.9 * drill_diameter).min(drill_diameter - 0.2).max(0.5 * drill_diameter)
}

/// Depth of a spot of `diameter` cut by a spot drill with `point_angle` (degrees): the
/// cone's radius over the tangent of half the angle.
pub fn spot_depth(diameter: f64, point_angle: f64) -> f64 {
    0.5 * diameter / (0.5 * point_angle.to_radians()).tan()
}

/// A spotting cycle (feed to depth, rapid out) per group of holes with the same top.
/// Fails if the tool is not a spot drill, if the spot is wider than the tool or than a
/// hole, deeper than a hole or than the tool's flutes, or if the parameters are not
/// valid.
pub fn spot_holes(holes: &[HoleFeature], tool: &Tool, p: &SpotParams) -> Result<Vec<DrillCycle>> {
    tool.validate()?;
    let crate::tool::ToolShape::Spot { point_angle } = tool.shape else {
        return Err(CamError::InvalidParameter {
            name: "tool",
            reason: "spotting needs a spot drill".into(),
        });
    };
    positive("feed", p.feed)?;
    positive("retract clearance", p.r_clearance)?;
    finite("safe Z", p.safe_z)?;
    positive("spot diameter", p.diameter)?;
    if p.diameter > tool.diameter {
        return Err(CamError::InvalidParameter {
            name: "spot diameter",
            reason: format!(
                "a {:.2} mm spot is wider than the {:.2} mm spot drill; choose a larger spot drill",
                p.diameter, tool.diameter
            ),
        });
    }
    let depth = spot_depth(p.diameter, point_angle);
    if depth > tool.flute_length {
        return Err(CamError::Unreachable(format!(
            "a {:.2} mm spot is {depth:.2} mm deep, deeper than the spot drill's flutes",
            p.diameter
        )));
    }
    let mut groups: Vec<(f64, Vec<Vec2>)> = Vec::new();
    for h in holes {
        if p.diameter > h.diameter {
            return Err(CamError::InvalidParameter {
                name: "spot diameter",
                reason: format!(
                    "a {:.2} mm spot is wider than the {:.2} mm hole and would cut a chamfer the part \
                     does not have",
                    p.diameter, h.diameter
                ),
            });
        }
        // Deeper than the hole, the cone would cut below a blind hole's floor, or out of
        // the part under it.
        if depth > h.top - h.bottom + 1e-9 {
            return Err(CamError::InvalidGeometry(format!(
                "a {:.2} mm spot is {depth:.2} mm deep, deeper than the hole at ({:.2}, {:.2}); \
                 spot it smaller",
                p.diameter, h.center.x, h.center.y
            )));
        }
        if h.top + p.r_clearance > p.safe_z {
            return Err(CamError::InvalidParameter {
                name: "safe Z",
                reason: "must be above the retract plane".into(),
            });
        }
        match groups.iter_mut().find(|g| (g.0 - h.top).abs() < 1e-6) {
            Some(g) => g.1.push(h.center),
            None => groups.push((h.top, vec![h.center])),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(top, pts)| DrillCycle {
            kind: CycleKind::Drill,
            points: nearest_order(pts),
            top,
            r_plane: top + p.r_clearance,
            z: top - depth,
            clearance: p.safe_z,
            feed: p.feed,
        })
        .collect())
}

/// Visits points in nearest-neighbour order from the first.
fn nearest_order(mut pts: Vec<Vec2>) -> Vec<Vec2> {
    let mut out = Vec::with_capacity(pts.len());
    if pts.is_empty() {
        return out;
    }
    let mut cur = pts.remove(0);
    out.push(cur);
    while !pts.is_empty() {
        let (k, _) = pts
            .iter()
            .enumerate()
            .map(|(k, p)| (k, p.distance(cur)))
            .fold((0, f64::INFINITY), |a, b| if b.1 < a.1 { b } else { a });
        cur = pts.remove(k);
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolpath::{Item, MoveKind, Toolpath};
    use anvil_kernel::{FaceId, v2};

    fn hole(x: f64, y: f64, d: f64, top: f64, bottom: f64, through: bool) -> HoleFeature {
        HoleFeature {
            center: v2(x, y),
            diameter: d,
            top,
            bottom,
            through,
            face: FaceId { feature: 1, index: 2 },
        }
    }

    #[test]
    fn through_and_blind_cycles() {
        let drill = Tool::drill(3, 6.0);
        let holes = vec![
            hole(10.0, 10.0, 6.0, 20.0, 0.0, true),
            hole(50.0, 10.0, 6.0, 20.0, 0.0, true),
            hole(30.0, 40.0, 6.0, 20.0, 12.0, false),
        ];
        let cycles = drill_holes(&holes, &drill, &DrillParams::new(150.0, 30.0), 0.0).unwrap();
        assert_eq!(cycles.len(), 2);
        let through = cycles.iter().find(|c| c.points.len() == 2).unwrap();
        // 20 mm through at 6 mm: chip-breaking pecks; depth past the bottom by point + 1.
        assert_eq!(through.kind, CycleKind::ChipBreak { peck: 6.0 });
        assert!((through.z - (-drill.point_length() - 1.0)).abs() < 1e-12);
        let blind = cycles.iter().find(|c| c.points.len() == 1).unwrap();
        assert_eq!(blind.kind, CycleKind::Drill);
        assert!((blind.z - (12.0 - drill.point_length())).abs() < 1e-12);
        // Expanded, every hole is fed to its depth and the tool ends at clearance.
        let mut tp = Toolpath::new();
        for c in cycles {
            tp.push(Item::Cycle(c));
        }
        let ex = tp.expanded();
        let deepest: Vec<f64> = ex.moves().filter(|m| m.kind == MoveKind::Entry).map(|m| m.to.z).collect();
        assert!(deepest.iter().any(|z| (*z - (12.0 - drill.point_length())).abs() < 1e-12));
        assert_eq!(ex.end().unwrap().z, 30.0);
    }

    #[test]
    fn an_undersize_drill_needs_the_undersize_allowed() {
        // A 0.51 in (12.954 mm) through hole and a 1/2 in (12.7 mm) drill: 0.254 under.
        let holes = vec![hole(10.0, 10.0, 12.954, 50.8, 0.0, true)];
        let drill = Tool::drill(3, 12.7);
        let mut p = DrillParams::new(35.0, 60.0);
        let err = drill_holes(&holes, &drill, &p, 0.0).unwrap_err();
        assert!(err.to_string().contains("0.25 mm under"), "{err}");
        p.max_undersize = 0.2; // 0.05 + 0.2 = 0.25 < 0.254: still refused
        assert!(drill_holes(&holes, &drill, &p, 0.0).is_err());
        p.max_undersize = 0.21;
        let cycles = drill_holes(&holes, &drill, &p, 0.0).unwrap();
        assert_eq!(cycles.len(), 1);
        assert!((cycles[0].z - (-drill.point_length() - 1.0)).abs() < 1e-12);
        // However much undersize is allowed, a drill larger than the hole is refused.
        p.max_undersize = 10.0;
        assert!(drill_holes(&holes, &Tool::drill(3, 13.1), &p, 0.0).is_err());
        assert!(drill_holes(&holes, &Tool::drill(3, 12.99), &p, 0.0).is_ok());
    }

    #[test]
    fn wrong_drill_or_breakout_is_an_error() {
        let holes = vec![hole(10.0, 10.0, 6.0, 20.0, 1.0, false)];
        assert!(drill_holes(&holes, &Tool::drill(3, 8.0), &DrillParams::new(150.0, 30.0), 0.0).is_err());
        // A blind hole 1 mm above the bottom of the part: the point would break out.
        assert!(drill_holes(&holes, &Tool::drill(3, 6.0), &DrillParams::new(150.0, 30.0), 0.0).is_err());
        assert!(
            drill_holes(&holes, &Tool::flat_end_mill(1, 6.0, 3), &DrillParams::new(150.0, 30.0), 0.0)
                .is_err()
        );
    }

    #[test]
    fn pecking_and_peck_follow_the_parameters() {
        let drill = Tool::drill(3, 12.7);
        // 50.8 mm through: past the point and breakthrough, deeper than 4 diameters.
        let holes = vec![hole(0.0, 0.0, 12.7, 50.8, 0.0, true)];
        let kind = |pecking: Pecking, peck: f64| {
            let mut p = DrillParams::new(150.0, 60.0);
            p.pecking = pecking;
            p.peck = peck;
            drill_holes(&holes, &drill, &p, 0.0).map(|c| c[0].kind)
        };
        // Today's rule is the default: chip-breaking pecks of one diameter.
        assert_eq!(kind(Pecking::ByDepth, 0.0).unwrap(), CycleKind::ChipBreak { peck: 12.7 });
        assert_eq!(kind(Pecking::ByDepthFullRetract, 3.175).unwrap(), CycleKind::Peck { peck: 3.175 });
        assert_eq!(kind(Pecking::Straight, 3.0).unwrap(), CycleKind::Drill);
        assert_eq!(kind(Pecking::ChipBreak, 2.0).unwrap(), CycleKind::ChipBreak { peck: 2.0 });
        assert_eq!(kind(Pecking::FullRetract, 0.0).unwrap(), CycleKind::Peck { peck: 12.7 });
        assert!(kind(Pecking::FullRetract, 0.05).is_err());
        assert!(kind(Pecking::FullRetract, -1.0).is_err());
        assert!(kind(Pecking::FullRetract, f64::NAN).is_err());

        // A hole up to three diameters deep is drilled straight by either depth rule.
        let shallow = vec![hole(0.0, 0.0, 12.7, 20.0, 0.0, true)];
        let mut p = DrillParams::new(150.0, 60.0);
        p.pecking = Pecking::ByDepthFullRetract;
        assert_eq!(drill_holes(&shallow, &drill, &p, 0.0).unwrap()[0].kind, CycleKind::Drill);
    }

    #[test]
    fn gummy_metals_peck_a_quarter_diameter_with_full_retract() {
        assert_eq!(pecking_for(MaterialGroup::Stainless, 12.7), (Pecking::ByDepthFullRetract, 3.175));
        assert_eq!(pecking_for(MaterialGroup::Titanium, 8.0), (Pecking::ByDepthFullRetract, 2.0));
        assert_eq!(pecking_for(MaterialGroup::Aluminum, 12.7), (Pecking::ByDepth, 0.0));
        assert_eq!(pecking_for(MaterialGroup::AlloySteel, 12.7), (Pecking::ByDepth, 0.0));
    }

    #[test]
    fn parameters_saved_before_pecking_load_with_todays_rule() {
        let old = r#"{"feed":150.0,"r_clearance":2.0,"safe_z":30.0,"breakthrough":1.0}"#;
        let p: DrillParams = serde_json::from_str(old).unwrap();
        assert_eq!((p.pecking, p.peck), (Pecking::ByDepth, 0.0));
    }

    #[test]
    fn spots_are_cones_a_little_smaller_than_the_drill() {
        assert!((spot_diameter(12.7) - 11.43).abs() < 1e-12);
        assert!((spot_diameter(1.0) - 0.8).abs() < 1e-12);
        assert!((spot_diameter(0.3) - 0.15).abs() < 1e-12);

        let spot = Tool::spot_drill(5, 16.0);
        let holes = vec![hole(10.0, 10.0, 12.7, 20.0, 0.0, true), hole(40.0, 10.0, 12.7, 20.0, 0.0, true)];
        let c = spot_holes(&holes, &spot, &SpotParams::new(100.0, 30.0, 11.43)).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, CycleKind::Drill);
        assert_eq!(c[0].points.len(), 2);
        // A 90 degree point: as deep as the cone's radius.
        assert!((c[0].z - (20.0 - 5.715)).abs() < 1e-9, "{}", c[0].z);
        assert!((c[0].r_plane - 22.0).abs() < 1e-12);

        // A 120 degree point is shallower: r / tan(60 degrees).
        let mut wide = spot.clone();
        wide.shape = crate::tool::ToolShape::Spot { point_angle: 120.0 };
        let c = spot_holes(&holes, &wide, &SpotParams::new(100.0, 30.0, 11.43)).unwrap();
        assert!((c[0].z - (20.0 - 5.715 / 3f64.sqrt())).abs() < 1e-9, "{}", c[0].z);
    }

    #[test]
    fn bad_spots_are_errors() {
        let holes = vec![hole(10.0, 10.0, 6.0, 20.0, 0.0, true)];
        let p = SpotParams::new(100.0, 30.0, 5.4);
        // Not a spot drill.
        assert!(spot_holes(&holes, &Tool::drill(3, 6.0), &p).is_err());
        // Wider than the spot drill, or than the hole (a chamfer the part does not have).
        assert!(spot_holes(&holes, &Tool::spot_drill(5, 4.0), &p).is_err());
        let wide = SpotParams::new(100.0, 30.0, 6.5);
        let e = spot_holes(&holes, &Tool::spot_drill(5, 10.0), &wide).unwrap_err();
        assert!(e.to_string().contains("chamfer"), "{e}");
        // Bad numbers, and a safe Z under the retract plane.
        assert!(spot_holes(&holes, &Tool::spot_drill(5, 10.0), &SpotParams::new(100.0, 30.0, 0.0)).is_err());
        assert!(spot_holes(&holes, &Tool::spot_drill(5, 10.0), &SpotParams::new(-1.0, 30.0, 5.4)).is_err());
        assert!(spot_holes(&holes, &Tool::spot_drill(5, 10.0), &SpotParams::new(100.0, 21.0, 5.4)).is_err());
        // A 90 degree cone of 18 mm is 9 mm deep: deeper than a 2 mm blind hole, so it would
        // cut below its floor (and here out of the part).
        let shallow = vec![hole(0.0, 0.0, 20.0, 8.0, 6.0, false)];
        let e = spot_holes(&shallow, &Tool::spot_drill(5, 20.0), &SpotParams::new(100.0, 30.0, 18.0))
            .unwrap_err();
        assert!(e.to_string().contains("deeper than the hole"), "{e}");
        assert!(spot_holes(&shallow, &Tool::spot_drill(5, 20.0), &SpotParams::new(100.0, 30.0, 4.0)).is_ok());
        // Deeper than the spot drill's flutes.
        let mut stubby = Tool::spot_drill(5, 10.0);
        stubby.flute_length = 2.0;
        assert!(spot_holes(&holes, &stubby, &p).is_err());
    }
}
