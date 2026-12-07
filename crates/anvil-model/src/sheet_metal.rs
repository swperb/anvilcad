//! Sheet metal: the part's sheet-metal parameters, and the Base Flange, Flange and Hem
//! features that bend parts from them.
//!
//! The behaviour is specified in `docs/re/sheet-metal.md`, studied with REA from
//! SOLIDWORKS's published help. Every bend is a pair of exact cylinders on one axis, the
//! inside one of the bend radius and the outside one a thickness larger, which is what
//! Check Design's sheet-metal checks recognise as a bend.
//!
//! Flanges and hems are built in the frame of their edge (see [`EdgeSite`]): looking along
//! the edge, *u* points out of the sheet's end face, *v* out of the broad face the bend
//! turns towards, and the sheet lies in `u <= 0`, `-T <= v <= 0`. Each one's cross-section
//! is drawn in that frame and extruded the length of the edge.

use crate::document::*;
use crate::exact;
use crate::failure::{mm, sketch_failed, sketch_missing, Cause};
use crate::flat_pattern::{Base, Run};
use crate::material::MaterialClass;
use crate::rebuild::{BuildState, ExactBody};
use crate::refgeom::value;
use crate::thin::{chains, wall_profiles};
use anvil_brep as brep;
use anvil_brep::boolean::contains_point;
use anvil_kernel::{v2, EdgeRef, Frame, Loop2, Profile, Seg2, Vec2, Vec3};
use glam::DVec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI};

/// The part's sheet-metal parameters (`docs/re/sheet-metal.md`, "Parameters").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SheetMetal {
    /// Sheet thickness, mm.
    pub thickness: Dim,
    /// Inside radius of every bend that does not set its own, mm.
    pub bend_radius: Dim,
    /// Where the neutral sheet lies, as a fraction of the thickness from the inside face.
    pub k_factor: Dim,
}

impl Default for SheetMetal {
    fn default() -> Self {
        SheetMetal { thickness: Dim::Value(2.0), bend_radius: Dim::Value(2.0), k_factor: Dim::Value(0.5) }
    }
}

/// Sheet-metal parameters with their values worked out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sheet {
    pub thickness: f64,
    pub bend_radius: f64,
    pub k_factor: f64,
}

impl Sheet {
    /// The length of the neutral sheet through a bend of inside radius `radius` turned
    /// through `angle` radians: BA = A (R + K T).
    pub fn bend_allowance(&self, radius: f64, angle: f64) -> f64 {
        angle * (radius + self.k_factor * self.thickness)
    }
}

impl SheetMetal {
    /// The parameters' values, or why they cannot be used.
    pub fn evaluate(&self, vars: &BTreeMap<String, f64>) -> Result<Sheet, Cause> {
        let thickness = value(&self.thickness, vars, "sheet thickness")?;
        let bend_radius = value(&self.bend_radius, vars, "bend radius")?;
        let k_factor = value(&self.k_factor, vars, "K-factor")?;
        if !(thickness > 0.0 && thickness.is_finite()) {
            return Err(Cause::told(
                "the sheet thickness must be greater than zero",
                "Edit the Base Flange and give the sheet a thickness greater than 0.",
            ));
        }
        if !(bend_radius > 0.0 && bend_radius.is_finite()) {
            return Err(Cause::told(
                "the bend radius must be greater than zero",
                "Edit the Base Flange and give the sheet a bend radius greater than 0; every bend is a round of that radius.",
            ));
        }
        if !(0.0..=1.0).contains(&k_factor) {
            return Err(Cause::told(
                format!("the K-factor is {k_factor}, and it must lie from 0 to 1"),
                "Edit the Base Flange and give a K-factor from 0 to 1; 0.5 puts the neutral sheet halfway through the thickness.",
            ));
        }
        Ok(Sheet { thickness, bend_radius, k_factor })
    }
}

/// A plate or bent profile made from a sketch: the first feature of a sheet-metal part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BaseFlangeFeature {
    pub sketch: u32,
    /// How far an open profile is extruded, mm. Unused for closed outlines, which are
    /// one thickness deep.
    #[serde(default = "default_depth")]
    pub depth: Dim,
    /// Extrude an open profile the other way from the sketch normal.
    #[serde(default)]
    pub reverse: bool,
    /// Extrude an open profile half each way from the sketch plane.
    #[serde(default)]
    pub mid_plane: bool,
    /// Thicken to the other side: below the sketch plane for a closed outline, to the
    /// right of an open profile walked from its first end.
    #[serde(default)]
    pub flip_side: bool,
}

fn default_depth() -> Dim {
    Dim::Value(20.0)
}

impl BaseFlangeFeature {
    pub fn new(sketch: u32) -> Self {
        BaseFlangeFeature {
            sketch,
            depth: default_depth(),
            reverse: false,
            mid_plane: false,
            flip_side: false,
        }
    }
}

/// Where a flange sits against the edge it is added to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlangePosition {
    /// The flange's outside face (its outer virtual sharp) stays on the original edge.
    #[default]
    OutsideOnEdge,
    /// The flange's inside face (its inner virtual sharp) stays on the original edge.
    InsideOnEdge,
    /// The bend starts at the original edge.
    BendAtEdge,
}

impl FlangePosition {
    pub const ALL: [FlangePosition; 3] =
        [FlangePosition::OutsideOnEdge, FlangePosition::InsideOnEdge, FlangePosition::BendAtEdge];

    pub fn label(self) -> &'static str {
        match self {
            FlangePosition::OutsideOnEdge => "Outside face on the edge",
            FlangePosition::InsideOnEdge => "Inside face on the edge",
            FlangePosition::BendAtEdge => "Bend at the edge",
        }
    }
}

/// Where a flange's length is measured from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LengthFrom {
    /// Where the outside faces would meet without the bend.
    #[default]
    OuterSharp,
    /// Where the inside faces would meet without the bend.
    InnerSharp,
}

impl LengthFrom {
    pub const ALL: [LengthFrom; 2] = [LengthFrom::OuterSharp, LengthFrom::InnerSharp];

    pub fn label(self) -> &'static str {
        match self {
            LengthFrom::OuterSharp => "Outer virtual sharp",
            LengthFrom::InnerSharp => "Inner virtual sharp",
        }
    }
}

/// A wall bent up from a straight edge of the sheet, the edge's full length.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlangeFeature {
    /// The edge between a broad face of the sheet and its square-cut end; none while the
    /// flange is new and no edge has been picked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeRef>,
    pub length: Dim,
    /// Bend angle, degrees: more than 0 and less than 180.
    pub angle: Dim,
    #[serde(default)]
    pub position: FlangePosition,
    #[serde(default)]
    pub length_from: LengthFrom,
    /// Bend towards the sheet's other broad face.
    #[serde(default)]
    pub reverse: bool,
    /// This flange's own inside bend radius; the part's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<Dim>,
}

impl Default for FlangeFeature {
    fn default() -> Self {
        FlangeFeature {
            edge: None,
            length: Dim::Value(20.0),
            angle: Dim::Value(90.0),
            position: FlangePosition::default(),
            length_from: LengthFrom::default(),
            reverse: false,
            radius: None,
        }
    }
}

/// The shape of a hem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HemKind {
    /// Folded flat onto the sheet.
    #[default]
    Closed,
    /// Folded back with a gap between it and the sheet.
    Open,
    /// Bent past 180 degrees and run back until it rests on the sheet.
    Teardrop,
    /// A bend through an angle with no straight run.
    Rolled,
}

impl HemKind {
    pub const ALL: [HemKind; 4] = [HemKind::Closed, HemKind::Open, HemKind::Teardrop, HemKind::Rolled];

    pub fn label(self) -> &'static str {
        match self {
            HemKind::Closed => "Closed",
            HemKind::Open => "Open",
            HemKind::Teardrop => "Teardrop",
            HemKind::Rolled => "Rolled",
        }
    }

    /// Whether the hem has a length (closed and open hems) or an angle and radius.
    pub fn has_length(self) -> bool {
        matches!(self, HemKind::Closed | HemKind::Open)
    }
}

/// Where a hem sits against the edge it is added to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HemPosition {
    /// The outside of the fold stays on the original edge.
    #[default]
    OutsideOnEdge,
    /// The fold starts at the original edge.
    BendAtEdge,
}

impl HemPosition {
    pub const ALL: [HemPosition; 2] = [HemPosition::OutsideOnEdge, HemPosition::BendAtEdge];

    pub fn label(self) -> &'static str {
        match self {
            HemPosition::OutsideOnEdge => "Fold outside on the edge",
            HemPosition::BendAtEdge => "Fold at the edge",
        }
    }
}

/// An edge of the sheet folded back on itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HemFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeRef>,
    #[serde(default)]
    pub kind: HemKind,
    #[serde(default)]
    pub position: HemPosition,
    /// Fold over the sheet's other broad face.
    #[serde(default)]
    pub reverse: bool,
    /// From the outside of the fold to the end of the hem, mm (closed and open hems).
    pub length: Dim,
    /// Between the sheet and the hem, mm (open hems).
    pub gap: Dim,
    /// Bend angle, degrees (teardrop and rolled hems).
    pub angle: Dim,
    /// Inside bend radius (teardrop and rolled hems); the part's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<Dim>,
}

impl Default for HemFeature {
    fn default() -> Self {
        HemFeature {
            edge: None,
            kind: HemKind::Closed,
            position: HemPosition::default(),
            reverse: false,
            length: Dim::Value(10.0),
            gap: Dim::Value(2.0),
            angle: Dim::Value(225.0),
            radius: None,
        }
    }
}

fn d3(v: Vec3) -> DVec3 {
    DVec3::new(v.x, v.y, v.z)
}

fn v3(d: DVec3) -> Vec3 {
    Vec3 { x: d.x, y: d.y, z: d.z }
}

/// Cross-section of a bend that starts at `u0`, turns towards +v through `angle` radians
/// with inside radius `r` (0 for a fold flattened onto itself), then runs straight on for
/// `run`. Face sources: 0 the face square to the sheet where the bend starts, 1 the
/// inside of the bend, 2 the inside of the run, 3 its end, 4 its outside, 5 the outside
/// of the bend.
pub fn bend_section(u0: f64, r: f64, t: f64, angle: f64, run: f64) -> Profile {
    let c = v2(u0, r);
    let end = angle - FRAC_PI_2;
    let i1 = c + Vec2::from_angle(end) * r;
    let o1 = c + Vec2::from_angle(end) * (r + t);
    let dir = Vec2::from_angle(angle);
    let mut segs = vec![Seg2::Line { a: v2(u0, -t), b: v2(u0, 0.0), source: 0 }];
    if r > 0.0 {
        segs.push(Seg2::Arc { center: c, radius: r, start: -FRAC_PI_2, sweep: angle, source: 1 });
    }
    if run > 0.0 {
        let (i2, o2) = (i1 + dir * run, o1 + dir * run);
        segs.push(Seg2::Line { a: i1, b: i2, source: 2 });
        segs.push(Seg2::Line { a: i2, b: o2, source: 3 });
        segs.push(Seg2::Line { a: o2, b: o1, source: 4 });
    } else {
        segs.push(Seg2::Line { a: i1, b: o1, source: 3 });
    }
    segs.push(Seg2::Arc { center: c, radius: r + t, start: end, sweep: -angle, source: 5 });
    Profile::new(Loop2::new(segs), vec![])
}

/// Cross-section of a teardrop hem: a bend through `angle` (more than pi, at most 3pi/2)
/// and a straight run along its last tangent down to the sheet's face (v = 0). Returns
/// the section and where the run's inside and outside faces land on the sheet.
pub fn teardrop_section(u0: f64, r: f64, t: f64, angle: f64) -> (Profile, Vec2, Vec2) {
    let c = v2(u0, r);
    let end = angle - FRAC_PI_2;
    let i1 = c + Vec2::from_angle(end) * r;
    let o1 = c + Vec2::from_angle(end) * (r + t);
    let dir = Vec2::from_angle(angle);
    let qi = i1 + dir * (-i1.y / dir.y);
    let qo = o1 + dir * (-o1.y / dir.y);
    let segs = vec![
        Seg2::Line { a: v2(u0, -t), b: v2(u0, 0.0), source: 0 },
        Seg2::Arc { center: c, radius: r, start: -FRAC_PI_2, sweep: angle, source: 1 },
        Seg2::Line { a: i1, b: qi, source: 2 },
        Seg2::Line { a: qi, b: qo, source: 3 },
        Seg2::Line { a: qo, b: o1, source: 4 },
        Seg2::Arc { center: c, radius: r + t, start: end, sweep: -angle, source: 5 },
    ];
    (Profile::new(Loop2::new(segs), vec![]), qi, qo)
}

/// Where a flange or hem goes: the edge's frame (x = u, y = v, z along the edge) and the
/// edge's extent along z.
#[derive(Clone, Copy, Debug)]
pub struct EdgeSite {
    pub frame: Frame,
    pub w0: f64,
    pub w1: f64,
    /// Which exact body the edge is on.
    body: usize,
}

impl EdgeSite {
    /// Whether the point at (u, v) in the edge's cross-section, halfway along it, is in the
    /// body the edge is on.
    fn solid_at(&self, bodies: &[ExactBody], p: Vec2) -> bool {
        let w = self.frame.to_world(p) + self.frame.z * (0.5 * (self.w0 + self.w1));
        bodies.get(self.body).is_some_and(|b| contains_point(b, d3(w)).unwrap_or(false))
    }
}

/// How far a face reaches from the line through `a` along `dir`, measured square to it.
fn reach_from(solid: &brep::Solid, face: &brep::topo::Face, a: DVec3, dir: DVec3) -> f64 {
    face.loops()
        .flat_map(|l| l.coedges.iter())
        .filter_map(|c| solid.edge(c.edge))
        .flat_map(|e| [e.start, e.end])
        .filter_map(|v| solid.vertex(v))
        .map(|v| {
            let d = v.point - a;
            (d - dir * d.dot(dir)).length()
        })
        .fold(0.0, f64::max)
}

/// Finds the edge on the exact bodies and works out its frame: which of its two faces is
/// the broad face of a `t` thick sheet and which the end across it.
pub fn edge_site(bodies: &[ExactBody], edge: &EdgeRef, t: f64, reverse: bool) -> Result<EdgeSite, Cause> {
    let found = exact::find_edges(bodies, edge);
    let (bi, eid) = match found.as_slice() {
        [one] => *one,
        [] => {
            return Err(Cause::told(
                "the edge it is on is no longer on the part",
                "Edit the feature and pick its edge again.",
            ))
        }
        _ => {
            return Err(Cause::told(
                "its edge has been split into several pieces",
                "Edit the feature and pick an edge that runs unbroken along the sheet.",
            ))
        }
    };
    let solid = &bodies[bi];
    let missing = || Cause::from("the edge's geometry is incomplete");
    let e = solid.edge(eid).ok_or_else(missing)?;
    let brep::geom::Curve::Line { dir, .. } = e.curve else {
        return Err(Cause::told(
            "its edge is curved",
            "Pick a straight edge; flanges and hems go on straight edges of the sheet.",
        ));
    };
    let a = solid.vertex(e.start).ok_or_else(missing)?.point;
    let b = solid.vertex(e.end).ok_or_else(missing)?.point;
    let mid = 0.5 * (a + b);
    let faces: Vec<&brep::topo::Face> = solid.edge_faces(eid).iter().filter_map(|f| solid.face(*f)).collect();
    let [fa, fb] = faces.as_slice() else { return Err(missing()) };
    let planar = |f: &brep::topo::Face| matches!(f.surface, brep::Surface::Plane { .. });
    if !planar(fa) || !planar(fb) {
        return Err(Cause::told(
            "one of the faces at its edge is curved",
            "Pick an edge where a flat face of the sheet meets its flat, square-cut end.",
        ));
    }
    let (na, nb) = (fa.normal_at(mid), fb.normal_at(mid));
    if na.dot(nb).abs() > 1e-6 {
        return Err(Cause::told(
            "the two faces at its edge do not meet square",
            "Pick an edge where a face of the sheet meets its square-cut end.",
        ));
    }
    // The broad face has the sheet `t` thick behind it, a little in from the end.
    let d = 0.05 * t;
    let inside = |p: DVec3| contains_point(solid, p).unwrap_or(false);
    let sheet_behind = |nf: DVec3, ns: DVec3| {
        let p = mid - ns * d;
        inside(p - nf * d) && inside(p - nf * (t - d)) && !inside(p - nf * (t + d))
    };
    let pick = match (sheet_behind(na, nb), sheet_behind(nb, na)) {
        // Both read as a sheet t thick: the end face is the narrower one.
        (true, true) => reach_from(solid, fb, a, dir) <= reach_from(solid, fa, a, dir),
        (true, false) => true,
        (false, true) => false,
        (false, false) => {
            return Err(Cause::told(
                format!("its edge is not along the end of a {} mm sheet", mm(t)),
                "Pick an edge where the sheet's face meets the narrow face across its end.",
            ))
        }
    };
    let (nf, ns) = if pick { (na, nb) } else { (nb, na) };
    let (origin, v) = if reverse { (a - nf * t, -nf) } else { (a, nf) };
    let w = ns.cross(v);
    let wb = (b - a).dot(w);
    Ok(EdgeSite {
        frame: Frame { origin: v3(origin), x: v3(ns), y: v3(v), z: v3(w) },
        w0: wb.min(0.0),
        w1: wb.max(0.0),
        body: bi,
    })
}

/// Angle in degrees, worked out and turned into radians.
fn radians(d: &Dim, vars: &BTreeMap<String, f64>, what: &str) -> Result<f64, Cause> {
    Ok(value(d, vars, what)?.to_radians())
}

/// The trim that clears the sheet between a bend starting at `u0 < 0` and the old edge.
fn trim(site: &EdgeSite, u0: f64, t: f64, id: u32) -> Result<Vec<ExactBody>, Cause> {
    let rect = Profile::new(Loop2::rectangle(v2(u0, -t), v2(0.0, 0.0), 10), vec![]);
    Ok(exact::extrude(&[rect], &site.frame, site.w0, site.w1, id)?)
}

impl Document {
    /// The part's sheet-metal parameters, worked out.
    pub fn sheet(&self, vars: &BTreeMap<String, f64>) -> Result<Sheet, Cause> {
        self.sheet_metal
            .as_ref()
            .ok_or_else(|| {
                Cause::told(
                    "the part has no sheet metal parameters",
                    "Start the part with a Base Flange, which sets the sheet's thickness and bend radius.",
                )
            })?
            .evaluate(vars)
    }

    /// The smallest inside bend radius the part's material allows for sheet `t` thick, and
    /// the material's name, when it has one.
    pub fn min_bend_radius(&self, t: f64) -> Option<(f64, String)> {
        let m = self.material.as_ref()?.resolved();
        match (m.class, m.min_bend_ratio) {
            (MaterialClass::Metal, Some(ratio)) => Some((ratio * t, m.name)),
            _ => None,
        }
    }

    /// Refuses a bend tighter than the material allows.
    fn check_bend(&self, radius: f64, t: f64) -> Result<(), Cause> {
        match self.min_bend_radius(t) {
            Some((min, name)) if radius + 1e-9 < min => Err(Cause::told(
                format!(
                    "its inside bend radius of {} mm is below the {} mm that {name} needs at {} mm thick, so the bend may crack",
                    mm(radius),
                    mm(min),
                    mm(t)
                ),
                format!("Use a bend radius of at least {} mm, or choose a material that bends tighter.", mm(min)),
            )),
            _ => Ok(()),
        }
    }

    /// The exact bodies a sheet-metal feature builds on.
    fn sheet_bodies(&self, st: &BuildState) -> Result<Vec<ExactBody>, Cause> {
        st.exact.clone().ok_or_else(|| {
            let from = st.faceted_from.as_ref().and_then(|(f, _)| self.feature(*f)).map(|f| f.name.clone());
            let from = from.unwrap_or_else(|| "an earlier feature".into());
            Cause::told(
                format!("sheet metal is built only on the exact kernel, and the part left it at {from}"),
                format!("Fix or suppress {from}, or move this feature before it."),
            )
        })
    }

    pub(crate) fn rebuild_base_flange(
        &self,
        id: u32,
        bf: &BaseFlangeFeature,
        st: &mut BuildState,
    ) -> Result<(), Cause> {
        let sheet = self.sheet(&st.variables)?;
        let (t, r) = (sheet.thickness, sheet.bend_radius);
        let sf = self.sketch(bf.sketch).ok_or_else(sketch_missing)?;
        let frame = *st.frames.get(&bf.sketch).ok_or_else(sketch_failed)?;
        self.sheet_bodies(st)?;
        let all = chains(&sf.sketch)?;
        if all.is_empty() {
            return Err(Cause::told(
                "its sketch has no curves",
                "Draw the flange's outline, or its profile as open lines, in the sketch.",
            ));
        }
        let open = all.iter().any(|c| !c.closed);
        let (profiles, z0, z1) = if !open {
            let profiles = sf.sketch.profiles()?;
            let z = if bf.flip_side { (-t, 0.0) } else { (0.0, t) };
            (profiles, z.0, z.1)
        } else {
            if all.iter().any(|c| c.closed) {
                return Err(Cause::told(
                    "its sketch mixes closed outlines with open lines",
                    "Use closed outlines for a flat plate, or open lines for a bent profile, not both.",
                ));
            }
            for chain in &all {
                if chain.segs.iter().any(|s| matches!(s, Seg2::Ellipse { .. } | Seg2::Cubic { .. })) {
                    return Err(Cause::told(
                        "its open profile has a spline or an ellipse, which flat sheet cannot be bent to",
                        "Draw the open profile with lines and arcs only.",
                    ));
                }
                check_corners(&chain.segs, r, t, bf.flip_side)?;
            }
            let wall = ThinWall {
                kind: ThinKind::OneDirection,
                thickness: Dim::Value(t),
                thickness2: Dim::Value(t),
                reverse: bf.flip_side,
                fillet: Some(Dim::Value(r)),
                cap: None,
            };
            let profiles = wall_profiles(&sf.sketch, &wall, t, t, Some(r))?;
            for inner in bend_radii(&profiles) {
                self.check_bend(inner, t)?;
            }
            let d = value(&bf.depth, &st.variables, "depth")?;
            if !(d > 0.0 && d.is_finite()) {
                return Err(Cause::told(
                    "its depth must be greater than zero",
                    "Edit the Base Flange and give it a depth greater than 0.",
                ));
            }
            let z = if bf.mid_plane {
                (-0.5 * d, 0.5 * d)
            } else if bf.reverse {
                (-d, 0.0)
            } else {
                (0.0, d)
            };
            (profiles, z.0, z.1)
        };
        let tools = exact::extrude(&profiles, &frame, z0, z1, id)?;
        join(st, id, &[], &tools, "base flange")?;
        let segs: Vec<Vec<Seg2>> = all.into_iter().map(|c| c.segs).collect();
        let base = if open { Base::Open(&segs) } else { Base::Plate(&profiles) };
        st.flat.base_flange(id, sheet, &frame, base, bf.flip_side, (z0, z1));
        Ok(())
    }

    pub(crate) fn rebuild_flange(
        &self,
        id: u32,
        fl: &FlangeFeature,
        st: &mut BuildState,
    ) -> Result<(), Cause> {
        let sheet = self.sheet(&st.variables)?;
        let t = sheet.thickness;
        let edge = fl.edge.ok_or_else(|| {
            Cause::told(
                "no edge is picked for it",
                "Edit the flange and click a straight edge along the end of the sheet.",
            )
        })?;
        let r = match &fl.radius {
            Some(d) => value(d, &st.variables, "bend radius")?,
            None => sheet.bend_radius,
        };
        if !(r > 0.0 && r.is_finite()) {
            return Err(Cause::told(
                "its bend radius must be greater than zero",
                "Give the flange a bend radius greater than 0, or use the part's.",
            ));
        }
        let angle = radians(&fl.angle, &st.variables, "angle")?;
        if !(angle > 1e-9 && angle < PI - 1e-9) {
            return Err(Cause::told(
                "its angle must be more than 0 and less than 180 degrees",
                "Give the flange an angle between 0 and 180 degrees; 90 makes a square flange.",
            ));
        }
        let length = value(&fl.length, &st.variables, "length")?;
        let half = (0.5 * angle).tan();
        let setback = match fl.length_from {
            LengthFrom::OuterSharp => (r + t) * half,
            LengthFrom::InnerSharp => r * half,
        };
        let run = length - setback;
        if !(run > 1e-9 && run.is_finite()) {
            return Err(Cause::told(
                format!("its length of {} mm is used up by the bend", mm(length)),
                format!("Make the flange longer than {} mm, or give it a smaller bend radius.", mm(setback)),
            ));
        }
        self.check_bend(r, t)?;
        let u0 = match fl.position {
            FlangePosition::OutsideOnEdge => -(r + t) * half,
            FlangePosition::InsideOnEdge => -r * half,
            FlangePosition::BendAtEdge => 0.0,
        };
        let bodies = self.sheet_bodies(st)?;
        let site = edge_site(&bodies, &edge, t, fl.reverse)?;
        let cut = self.trim_for(&bodies, &site, u0, t, id)?;
        let tool = exact::extrude(&[bend_section(u0, r, t, angle, run)], &site.frame, site.w0, site.w1, id)?;
        join(st, id, &cut, &tool, "flange")?;
        st.flat.attach(id, &site, u0, r, angle, Run::Straight(run));
        Ok(())
    }

    /// The trim for a bend starting at `u0`, after checking there is flat sheet to take
    /// it from.
    fn trim_for(
        &self,
        bodies: &[ExactBody],
        site: &EdgeSite,
        u0: f64,
        t: f64,
        id: u32,
    ) -> Result<Vec<ExactBody>, Cause> {
        if u0 >= 0.0 {
            return Ok(Vec::new());
        }
        if !site.solid_at(bodies, v2(u0 - 0.05 * t, -0.5 * t)) {
            return Err(Cause::told(
                format!("the sheet behind its edge is shorter than the {} mm the bend takes up", mm(-u0)),
                "Use Bend at the edge, or a smaller bend radius.",
            ));
        }
        trim(site, u0, t, id)
    }

    pub(crate) fn rebuild_hem(&self, id: u32, hm: &HemFeature, st: &mut BuildState) -> Result<(), Cause> {
        let sheet = self.sheet(&st.variables)?;
        let t = sheet.thickness;
        let edge = hm.edge.ok_or_else(|| {
            Cause::told(
                "no edge is picked for it",
                "Edit the hem and click a straight edge along the end of the sheet.",
            )
        })?;
        let vars = &st.variables;
        let radius = || -> Result<f64, Cause> {
            let r = match &hm.radius {
                Some(d) => value(d, vars, "bend radius")?,
                None => sheet.bend_radius,
            };
            if !(r > 0.0 && r.is_finite()) {
                return Err(Cause::told(
                    "its bend radius must be greater than zero",
                    "Give the hem a bend radius greater than 0, or use the part's.",
                ));
            }
            Ok(r)
        };
        let run_for = |r: f64| -> Result<f64, Cause> {
            let length = value(&hm.length, vars, "length")?;
            let run = length - (r + t);
            if !(run > 1e-9 && run.is_finite()) {
                return Err(Cause::told(
                    format!("its length of {} mm is used up by the fold", mm(length)),
                    format!("Make the hem longer than {} mm.", mm(r + t)),
                ));
            }
            Ok(run)
        };
        // (inside radius, angle, straight run); a teardrop's run is found from the sheet.
        let (r, angle, run) = match hm.kind {
            HemKind::Closed => (0.0, PI, run_for(0.0)?),
            HemKind::Open => {
                let gap = value(&hm.gap, vars, "gap")?;
                if !(gap > 0.0 && gap.is_finite()) {
                    return Err(Cause::told(
                        "its gap must be greater than zero",
                        "Give the open hem a gap greater than 0, or make it a closed hem.",
                    ));
                }
                (0.5 * gap, PI, run_for(0.5 * gap)?)
            }
            HemKind::Teardrop => {
                let a = radians(&hm.angle, vars, "angle")?;
                if !(a > PI + 1e-9 && a <= 1.5 * PI + 1e-9) {
                    return Err(Cause::told(
                        "a teardrop hem's angle must be more than 180 and at most 270 degrees",
                        "Give the hem an angle between 180 and 270 degrees, or make it an open hem.",
                    ));
                }
                (radius()?, a, 0.0)
            }
            HemKind::Rolled => {
                let a = radians(&hm.angle, vars, "angle")?;
                if !(a > 1e-9 && a <= 1.5 * PI + 1e-9) {
                    return Err(Cause::told(
                        "a rolled hem's angle must be more than 0 and at most 270 degrees",
                        "Give the hem an angle up to 270 degrees; past that it would run into the sheet.",
                    ));
                }
                (radius()?, a, 0.0)
            }
        };
        if hm.kind != HemKind::Closed {
            self.check_bend(r, t)?;
        }
        let u0 = match hm.position {
            HemPosition::OutsideOnEdge => -(r + t),
            HemPosition::BendAtEdge => 0.0,
        };
        let bodies = self.sheet_bodies(st)?;
        let site = edge_site(&bodies, &edge, t, hm.reverse)?;
        let mut flat_run = Run::Straight(run);
        let section = if hm.kind == HemKind::Teardrop {
            let (section, qi, qo) = teardrop_section(u0, r, t, angle);
            flat_run = Run::Teardrop { qi, qo };
            let lands = |q: Vec2| site.solid_at(&bodies, v2(q.x, -0.5 * t));
            if !(qi.x < u0 - 1e-6 && lands(qi) && lands(qo)) {
                return Err(Cause::told(
                    "the teardrop's straight run would land beyond the sheet",
                    "Give the hem a larger angle or a smaller radius, so it comes down on the sheet.",
                ));
            }
            section
        } else {
            bend_section(u0, r, t, angle, run)
        };
        let cut = self.trim_for(&bodies, &site, u0, t, id)?;
        let tool = exact::extrude(&[section], &site.frame, site.w0, site.w1, id)?;
        join(st, id, &cut, &tool, "hem")?;
        st.flat.attach(id, &site, u0, r, angle, flat_run);
        Ok(())
    }
}

/// Cuts `cut` from the part and joins `add` to it, on the exact kernel.
fn join(st: &mut BuildState, id: u32, cut: &[ExactBody], add: &[ExactBody], what: &str) -> Result<(), Cause> {
    let ok = st.exact_step(id, |bodies| {
        let mut out = bodies.to_vec();
        for c in cut {
            out = exact::combine(&out, c, BodyOp::Cut)?;
        }
        for a in add {
            out = exact::combine(&out, a, BodyOp::Boss)?;
        }
        Ok(out)
    });
    if ok {
        return Ok(());
    }
    let reason = st.faceted_from.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    Err(Cause::detailed(
        format!("the {what} could not be joined to the part"),
        "Check that it does not run into another part of the sheet, or undo the last change.",
        reason,
    ))
}

/// Refuses an open profile whose corners leave no room for their bends: each bend of
/// inside radius `r` needs `rad / tan(half the corner)` of straight line on both sides,
/// where `rad` is the radius of the sketch line's own path round the corner.
fn check_corners(segs: &[Seg2], r: f64, t: f64, flip: bool) -> Result<(), Cause> {
    let mut avail: Vec<f64> = segs
        .iter()
        .map(|s| match s {
            Seg2::Line { a, b, .. } => a.distance(*b),
            _ => 0.0,
        })
        .collect();
    for k in 0..segs.len().saturating_sub(1) {
        let (Seg2::Line { a, b, .. }, Seg2::Line { b: nb, .. }) = (segs[k], segs[k + 1]) else { continue };
        let (u, w) = ((b - a).normalized(), (nb - b).normalized());
        let turn = u.cross(w);
        if turn.abs() < 1e-9 {
            continue;
        }
        // The sheet is to the left of the profile (to the right when flipped); a left turn
        // has its inside on the left.
        let rad = r + if (turn > 0.0) != flip { t } else { 0.0 };
        let half = 0.5 * (-u.dot(w)).clamp(-1.0, 1.0).acos();
        let setback = rad / half.tan();
        avail[k] -= setback;
        avail[k + 1] -= setback;
        if avail[k] < -1e-9 || avail[k + 1] < -1e-9 {
            return Err(Cause::told(
                format!("a {} mm bend does not fit between the lines at one of its profile's corners", mm(r)),
                "Lengthen the lines next to that corner, or use a smaller bend radius.",
            ));
        }
    }
    Ok(())
}

/// The inside radius of each bend in an open profile's wall: the smaller of each pair of
/// arcs on one centre.
fn bend_radii(walls: &[Profile]) -> Vec<f64> {
    let mut bends: Vec<(Vec2, f64)> = Vec::new();
    for seg in walls.iter().flat_map(|p| p.loops()).flat_map(|l| l.segs.iter()) {
        if let Seg2::Arc { center, radius, .. } = *seg {
            match bends.iter_mut().find(|(c, _)| c.distance(center) < 1e-7) {
                Some(b) => b.1 = b.1.min(radius),
                None => bends.push((center, radius)),
            }
        }
    }
    bends.into_iter().map(|b| b.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(p: &Profile) -> f64 {
        p.area()
    }

    #[test]
    fn bend_section_areas() {
        let (r, t) = (2.0, 1.5);
        // A square flange: a quarter annulus and a strip.
        let a = area(&bend_section(0.0, r, t, FRAC_PI_2, 10.0));
        let want = 0.25 * PI * ((r + t).powi(2) - r * r) + 10.0 * t;
        assert!((a - want).abs() < 1e-9, "{a} vs {want}");
        // A closed hem: a half disc of radius t and the return.
        let a = area(&bend_section(-t, 0.0, t, PI, 5.0));
        let want = 0.5 * PI * t * t + 5.0 * t;
        assert!((a - want).abs() < 1e-9, "{a} vs {want}");
    }

    #[test]
    fn teardrop_lands_on_the_sheet() {
        let (r, t) = (2.0, 1.0);
        let (p, qi, qo) = teardrop_section(0.0, r, t, 1.5 * PI);
        assert!((qi.x + r).abs() < 1e-12 && qi.y.abs() < 1e-12, "{qi:?}");
        assert!((qo.x + r + t).abs() < 1e-12 && qo.y.abs() < 1e-12, "{qo:?}");
        // Three quarters of an annulus and a 1 x r strip down to the sheet.
        let want = 0.75 * PI * ((r + t).powi(2) - r * r) + t * r;
        assert!((p.area() - want).abs() < 1e-9, "{} vs {want}", p.area());
    }

    #[test]
    fn allowance_and_parameter_limits() {
        let s = SheetMetal::default().evaluate(&BTreeMap::new()).unwrap_or_else(|e| panic!("{e:?}"));
        assert!((s.bend_allowance(s.bend_radius, FRAC_PI_2) - 1.5 * PI).abs() < 1e-12);
        for bad in [
            SheetMetal { thickness: Dim::Value(0.0), ..SheetMetal::default() },
            SheetMetal { bend_radius: Dim::Value(-1.0), ..SheetMetal::default() },
            SheetMetal { k_factor: Dim::Value(1.2), ..SheetMetal::default() },
        ] {
            assert!(bad.evaluate(&BTreeMap::new()).is_err(), "{bad:?}");
        }
    }
}
