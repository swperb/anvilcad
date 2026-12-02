//! Fastener bosses: round posts standing on a face, with a hole down the middle for a
//! thread-forming screw or a heat-set insert, placed at the points of a sketch.
//!
//! The behaviour follows the specification in `docs/re/fastening-features.md`. Each boss
//! is its half-section turned about the boss's axis, so the exact kernel builds it from
//! planes, cylinders and cones, and the faceted kernel builds it like any revolve.

use crate::document::*;
use crate::failure::Cause;
use crate::hole::Standard;
use crate::kernel::ExactKernel;
use crate::rebuild::{apply, BuildState, EXACT};
use crate::refgeom::{num_text as n, value};
use anvil_kernel::build::revolve;
use anvil_kernel::{v2, Frame, Loop2, Profile, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a boss's height is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BossEnd {
    /// A typed height.
    #[default]
    Height,
    /// Up to a plane or flat face, short of it by a gap.
    UpToFace,
}

impl BossEnd {
    pub const ALL: [BossEnd; 2] = [BossEnd::Height, BossEnd::UpToFace];

    pub fn label(&self) -> &'static str {
        match self {
            BossEnd::Height => "Height",
            BossEnd::UpToFace => "Up to face",
        }
    }
}

/// What the boss's hole takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fastening {
    /// A thread-forming screw cut straight into the plastic.
    Screw,
    /// A heat-set threaded insert.
    #[default]
    Insert,
}

impl Fastening {
    pub const ALL: [Fastening; 2] = [Fastening::Insert, Fastening::Screw];

    pub fn label(&self) -> &'static str {
        match self {
            Fastening::Screw => "Thread-forming screw",
            Fastening::Insert => "Heat-set insert",
        }
    }

    /// The sizes this fastening comes in for `standard`.
    pub fn size_names(&self, standard: Standard) -> Vec<&'static str> {
        match self {
            Fastening::Screw => standard.sizes().iter().map(|s| s.name).collect(),
            Fastening::Insert => inserts(standard).iter().map(|s| s.name).collect(),
        }
    }
}

/// Which table a boss's sizes were taken from, kept so the editor can show and change the
/// size. The dimensions on the feature are what build the boss.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BossSize {
    pub fastening: Fastening,
    pub standard: Standard,
    /// The thread size, e.g. "M3" or "#6-32".
    pub size: String,
}

/// A boss made at every free point of a sketch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FastenerBossFeature {
    /// The sketch whose free points (points that are not the origin and belong to no line,
    /// arc or circle) place the bosses. The bosses stand square to its plane.
    pub sketch: u32,
    /// Diameter at the top of the boss; draft widens it towards the base.
    pub diameter: Dim,
    #[serde(default)]
    pub end: BossEnd,
    /// The height, for [`BossEnd::Height`].
    pub height: Dim,
    /// The plane or flat face the bosses go up to, for [`BossEnd::UpToFace`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PlaneRef>,
    /// How far short of the target the bosses stop, for [`BossEnd::UpToFace`].
    pub gap: Dim,
    /// Draft of the boss's side, degrees.
    pub draft: Dim,
    /// The hole's diameter at the top of the boss.
    pub hole_diameter: Dim,
    /// The hole's depth from the top of the boss, or `None` for down to its base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_depth: Option<Dim>,
    /// Draft of the hole, degrees; it narrows the hole going in.
    pub hole_draft: Dim,
    /// Stand the bosses on the other side of the sketch plane.
    #[serde(default)]
    pub reverse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<BossSize>,
}

/// The draft a new boss has, degrees.
pub const DEFAULT_DRAFT: f64 = 0.5;
/// The height a new boss has, mm.
pub const DEFAULT_HEIGHT: f64 = 10.0;
/// A screw boss's diameter, as a multiple of the screw's nominal diameter.
pub const SCREW_BOSS_RATIO: f64 = 2.5;

/// Rounds a table-derived size to a thousandth of a millimetre, so `4.0 + 2 * 1.6` shows
/// as 7.2.
fn tidy(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl FastenerBossFeature {
    /// A boss for `size` of `fastening` from `standard`, `DEFAULT_HEIGHT` high with
    /// `DEFAULT_DRAFT`. Returns `None` for a size the table does not have.
    pub fn sized(sketch: u32, fastening: Fastening, standard: Standard, size: &str) -> Option<Self> {
        let mut b = FastenerBossFeature {
            sketch,
            diameter: Dim::Value(0.0),
            end: BossEnd::Height,
            height: Dim::Value(DEFAULT_HEIGHT),
            target: None,
            gap: Dim::Value(0.0),
            draft: Dim::Value(DEFAULT_DRAFT),
            hole_diameter: Dim::Value(0.0),
            hole_depth: None,
            hole_draft: Dim::Value(0.0),
            reverse: false,
            size: None,
        };
        b.set_size(fastening, standard, size).then_some(b)
    }

    /// Refills the boss and hole diameters and the hole depth from a table size, keeping
    /// the height, drafts and placement. Returns false, changing nothing, for a size the
    /// table does not have.
    pub fn set_size(&mut self, fastening: Fastening, standard: Standard, size: &str) -> bool {
        let name = size.trim_end_matches(" (custom)");
        match fastening {
            Fastening::Screw => {
                let Some(s) = standard.size(name) else { return false };
                self.diameter = Dim::Value(tidy(SCREW_BOSS_RATIO * s.major));
                self.hole_diameter = Dim::Value(tidy(s.tap_drill));
                self.hole_depth = None;
            }
            Fastening::Insert => {
                let Some(s) = insert(standard, name) else { return false };
                self.diameter = Dim::Value(s.boss_diameter());
                self.hole_diameter = Dim::Value(s.hole);
                self.hole_depth = Some(Dim::Value(s.hole_depth()));
            }
        }
        self.size = Some(BossSize { fastening, standard, size: name.into() });
        true
    }

    /// Feature ids this feature depends on: its sketch, and the plane or face it goes up
    /// to.
    pub fn dependencies(&self) -> Vec<u32> {
        let mut deps = vec![self.sketch];
        if self.end == BossEnd::UpToFace {
            match self.target {
                Some(PlaneRef::Face(f)) => deps.push(f.feature),
                Some(PlaneRef::Feature(f)) => deps.push(f),
                _ => {}
            }
        }
        deps
    }

    /// Resolves every dimension except the height, and checks them.
    pub fn resolve(&self, vars: &BTreeMap<String, f64>) -> Result<BossSection, Cause> {
        let num = |d: &Dim, what: &str| value(d, vars, what);
        let sec = BossSection {
            diameter: num(&self.diameter, "boss diameter")?,
            draft: num(&self.draft, "draft")?,
            hole_diameter: num(&self.hole_diameter, "hole diameter")?,
            hole_depth: self.hole_depth.as_ref().map(|d| num(d, "hole depth")).transpose()?,
            hole_draft: num(&self.hole_draft, "hole draft")?,
        };
        sec.check()?;
        Ok(sec)
    }
}

/// A boss's resolved dimensions except its height, in millimetres and degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BossSection {
    pub diameter: f64,
    pub draft: f64,
    pub hole_diameter: f64,
    /// `None` for down to the base.
    pub hole_depth: Option<f64>,
    pub hole_draft: f64,
}

/// The steepest draft a boss or its hole may have, degrees.
pub const MAX_DRAFT: f64 = 45.0;

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

impl BossSection {
    fn check(&self) -> Result<(), Cause> {
        if !positive(self.diameter) {
            return Err(Cause::told(
                format!("the boss diameter ({} mm) must be greater than zero", n(self.diameter)),
                "Give the boss a diameter above 0, or pick a size.",
            ));
        }
        if !positive(self.hole_diameter) {
            return Err(Cause::told(
                format!("the hole diameter ({} mm) must be greater than zero", n(self.hole_diameter)),
                "Give the hole a diameter above 0, or pick a size.",
            ));
        }
        if self.hole_diameter >= self.diameter {
            return Err(Cause::told(
                format!(
                    "the hole ({} mm) must be narrower than the top of the boss ({} mm)",
                    n(self.hole_diameter),
                    n(self.diameter)
                ),
                "Make the boss wider or the hole narrower.",
            ));
        }
        if let Some(d) = self.hole_depth.filter(|&d| !positive(d)) {
            return Err(Cause::told(
                format!("the hole depth ({} mm) must be greater than zero", n(d)),
                "Give the hole a depth above 0, or take it down to the base.",
            ));
        }
        for (what, a) in [("draft", self.draft), ("hole draft", self.hole_draft)] {
            if !(a.is_finite() && (0.0..MAX_DRAFT).contains(&a)) {
                return Err(Cause::told(
                    format!("the {what} ({} degrees) must be from 0 up to {} degrees", n(a), n(MAX_DRAFT)),
                    "Use a small draft such as 0.5 or 1 degree, or 0 for none.",
                ));
            }
        }
        Ok(())
    }

    /// Checks the section against a height and returns the hole's depth for it.
    pub fn depth_for(&self, height: f64) -> Result<f64, Cause> {
        if !positive(height) {
            return Err(Cause::told(
                format!("the boss height ({} mm) must be greater than zero", n(height)),
                "Give the boss a height above 0.",
            ));
        }
        let depth = self.hole_depth.unwrap_or(height);
        let floor = 0.5 * self.hole_diameter - depth * self.hole_draft.to_radians().tan();
        if floor <= 1e-6 {
            return Err(Cause::told(
                format!(
                    "a hole {} mm across at the top, drafted {} degrees, closes up before its floor {} mm down",
                    n(self.hole_diameter),
                    n(self.hole_draft),
                    n(depth)
                ),
                "Make the hole draft smaller, the hole wider, or the hole shallower.",
            ));
        }
        Ok(depth)
    }

    /// The hole's radius at height `y` above the base, for a boss `height` high.
    fn hole_radius(&self, height: f64, y: f64) -> f64 {
        0.5 * self.hole_diameter - (height - y) * self.hole_draft.to_radians().tan()
    }

    /// The boss with its hole, as a half-section: points `(radius, height above the base)`
    /// round a closed outline. A hole that goes deeper than the boss ends at the base here;
    /// [`Self::below`] carries it on.
    pub fn outline(&self, height: f64) -> Result<Vec<Vec2>, Cause> {
        let depth = self.depth_for(height)?;
        let top = 0.5 * self.diameter;
        let base = top + height * self.draft.to_radians().tan();
        let floor_y = (height - depth).max(0.0);
        let floor_r = self.hole_radius(height, floor_y);
        let mut pts = Vec::new();
        if floor_y > 0.0 {
            pts.push(v2(0.0, 0.0));
        } else {
            pts.push(v2(floor_r, 0.0));
        }
        pts.push(v2(base, 0.0));
        pts.push(v2(top, height));
        pts.push(v2(0.5 * self.hole_diameter, height));
        if floor_y > 0.0 {
            pts.push(v2(floor_r, floor_y));
            pts.push(v2(0.0, floor_y));
        }
        Ok(pts)
    }

    /// The part of the hole below the boss's base, as a half-section, when the hole goes
    /// deeper than the boss.
    pub fn below(&self, height: f64) -> Result<Option<Vec<Vec2>>, Cause> {
        let depth = self.depth_for(height)?;
        if depth <= height + 1e-9 {
            return Ok(None);
        }
        let y = height - depth;
        Ok(Some(vec![
            v2(0.0, 0.0),
            v2(self.hole_radius(height, 0.0), 0.0),
            v2(self.hole_radius(height, y), y),
            v2(0.0, y),
        ]))
    }

    /// The volume a boss `height` high adds to a flat face, less any hole below the base,
    /// from the outlines (Pappus), for checks.
    pub fn volume(&self, height: f64) -> Result<f64, Cause> {
        let turned = |p: &[Vec2]| {
            let mut v = 0.0;
            for i in 0..p.len() {
                let (a, b) = (p[i], p[(i + 1) % p.len()]);
                v += (a.y - b.y) * (a.x * a.x + a.x * b.x + b.x * b.x);
            }
            (std::f64::consts::PI / 3.0 * v).abs()
        };
        let below = self.below(height)?.map_or(0.0, |p| turned(&p));
        Ok(turned(&self.outline(height)?) - below)
    }
}

/// One heat-set insert, in millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertSize {
    /// The thread, e.g. "M3".
    pub name: &'static str,
    /// The insert's length.
    pub length: f64,
    /// The insert's outside diameter.
    pub outer: f64,
    /// The hole it goes into.
    pub hole: f64,
    /// The least wall to leave round the hole.
    pub wall: f64,
}

impl InsertSize {
    /// The boss diameter: the hole and its minimum wall all round.
    pub fn boss_diameter(&self) -> f64 {
        tidy(self.hole + 2.0 * self.wall)
    }

    /// A blind hole for the insert: its length and 1 mm more.
    pub fn hole_depth(&self) -> f64 {
        tidy(self.length + 1.0)
    }
}

macro_rules! inserts {
    ($($name:literal $l:literal $d1:literal $d2:literal $w:literal;)*) => {
        &[$(InsertSize { name: $name, length: $l, outer: $d1, hole: $d2, wall: $w }),*]
    };
}

/// Metric heat-set inserts: length, outside diameter, hole diameter and minimum wall, from
/// CNC Kitchen's published "Dimensions & Design Guidelines" for its inserts in 3D-printed
/// thermoplastics. See `docs/re/fastening-features.md` (source N1).
pub const METRIC_INSERTS: &[InsertSize] = inserts![
    "M2"   3.0  3.6  3.2  1.3;
    "M2.5" 4.0  4.6  4.0  1.6;
    "M3"   5.7  4.6  4.0  1.6;
    "M4"   8.1  6.3  5.7  2.1;
    "M5"   9.5  7.1  6.5  2.6;
    "M6"   12.7 8.7  8.1  3.3;
    "M8"   12.7 10.2 9.7  4.5;
    "M10"  12.7 12.6 12.0 6.0;
];

/// Unified inch heat-set inserts, in millimetres, from the same source as
/// [`METRIC_INSERTS`].
pub const INCH_INSERTS: &[InsertSize] = inserts![
    "#4-40"   5.7  4.6  4.0  1.6;
    "#6-32"   7.1  5.4  4.8  1.8;
    "#8-32"   8.2  6.3  5.7  2.1;
    "#10-24"  9.5  7.1  6.5  2.6;
    "1/4-20"  12.7 8.7  8.1  3.3;
    "5/16-18" 12.7 10.2 9.7  4.5;
    "3/8-16"  12.7 12.5 12.0 6.0;
];

/// The inserts a standard has.
pub fn inserts(standard: Standard) -> &'static [InsertSize] {
    match standard {
        Standard::IsoMetric => METRIC_INSERTS,
        Standard::AnsiInch => INCH_INSERTS,
    }
}

pub fn insert(standard: Standard, name: &str) -> Option<&'static InsertSize> {
    inserts(standard).iter().find(|s| s.name == name)
}

/// The sketch frame of a boss's sketch, or why it is missing.
fn sketch_frame(doc: &Document, sketch: u32, st: &BuildState) -> Result<Frame, Cause> {
    let lost = || {
        Cause::told(
            "the sketch that places the bosses failed, is suppressed or is missing",
            "Fix or unsuppress that sketch, or edit the boss and place it again.",
        )
    };
    doc.sketch(sketch).ok_or_else(lost)?;
    st.frames.get(&sketch).copied().ok_or_else(lost)
}

impl Document {
    /// Adds one boss at each free point of the boss's sketch; see
    /// `docs/re/fastening-features.md`.
    pub(crate) fn rebuild_fastener_boss(
        &self,
        id: u32,
        b: &FastenerBossFeature,
        st: &mut BuildState,
    ) -> Result<(), Cause> {
        let frame = sketch_frame(self, b.sketch, st)?;
        let sketch = &self.sketch(b.sketch).ok_or_else(crate::failure::sketch_missing)?.sketch;
        let centers = crate::hole::positions(sketch);
        if centers.is_empty() {
            return Err(Cause::told(
                "the sketch has no points to place bosses at",
                "Add sketch points where the bosses go, on the face they stand on.",
            ));
        }
        let section = b.resolve(&st.variables)?;
        if st.body.is_empty() {
            return Err(Cause::told(
                "there is no part to stand the boss on",
                "Move the boss after the features that make the part, such as its shell.",
            ));
        }
        let out = if b.reverse { -frame.z } else { frame.z };
        let world = |c: Vec2| frame.origin + frame.x * c.x + frame.y * c.y;

        // Each boss's height, base point and section.
        let mut bosses = Vec::new();
        let target = match b.end {
            BossEnd::Height => None,
            BossEnd::UpToFace => {
                let plane = b.target.as_ref().ok_or_else(|| {
                    Cause::told(
                        "no plane or face is picked for the bosses to go up to",
                        "Edit the boss and pick the plane or flat face its top should meet.",
                    )
                })?;
                Some((self.resolve_plane(plane, st)?, value(&b.gap, &st.variables, "gap")?))
            }
        };
        if let Some((_, gap)) = target.filter(|(_, g)| !(g.is_finite() && *g >= 0.0)) {
            return Err(Cause::told(
                format!("the gap ({} mm) cannot be less than zero", n(gap)),
                "Give a gap of 0 for the boss to meet the face, or more to stop short of it.",
            ));
        }
        for &c in &centers {
            let base = world(c);
            let height = match target {
                None => value(&b.height, &st.variables, "height")?,
                Some((plane, gap)) => height_to(base, out, &plane, gap)?,
            };
            bosses.push((base, height));
        }

        let place = |base: Vec3| {
            let x = frame.x;
            Frame { origin: base, x, y: out, z: x.cross(out) }
        };
        let axis = (v2(0.0, 0.0), v2(0.0, 1.0));
        let full = std::f64::consts::TAU;
        let profile = |pts: &[Vec2]| [Profile::new(Loop2::polygon(pts, 0), vec![])];

        // Each boss as (where, the boss with its hole, the hole below its base).
        let mut parts = Vec::new();
        for &(base, height) in &bosses {
            parts.push((
                place(base),
                profile(&section.outline(height)?),
                section.below(height)?.map(|p| profile(&p)),
            ));
        }

        let floating = |at: Vec3| {
            Cause::told(
                format!(
                    "the boss at ({}, {}, {}) does not touch the part, so it would stand on its own",
                    n(at.x),
                    n(at.y),
                    n(at.z)
                ),
                "Put the boss's sketch point on a face of the part, or turn on Reverse direction if it points away from it.",
            )
        };
        let mut lone = None;
        let done = st.exact_step(id, |bodies| {
            let mut now = bodies.to_vec();
            for (frame, boss, below) in &parts {
                let before = now.len();
                for t in EXACT.revolve(boss, frame, axis.0, axis.1, full, id)? {
                    now = EXACT.combine(&now, &t, BodyOp::Boss)?;
                }
                if now.len() > before {
                    lone = Some(frame.origin);
                    return Err("a boss does not touch the part".into());
                }
                if let Some(below) = below {
                    for t in EXACT.revolve(below, frame, axis.0, axis.1, full, id)? {
                        now = EXACT.combine(&now, &t, BodyOp::Cut)?;
                    }
                }
            }
            Ok(now)
        });
        if let Some(at) = lone {
            return Err(floating(at));
        }
        if !done {
            for (frame, boss, below) in &parts {
                if st.body.face_at(frame.origin, 1e-6).is_none() {
                    return Err(floating(frame.origin));
                }
                apply(&mut st.body, &revolve(boss, frame, axis.0, axis.1, full, id)?, BodyOp::Boss)?;
                if let Some(below) = below {
                    apply(&mut st.body, &revolve(below, frame, axis.0, axis.1, full, id)?, BodyOp::Cut)?;
                }
            }
        }
        Ok(())
    }
}

/// The height of a boss standing at `base` along `out` up to `plane`, short of it by
/// `gap`.
fn height_to(base: Vec3, out: Vec3, plane: &Frame, gap: f64) -> Result<f64, Cause> {
    let across = out.dot(plane.z);
    if across.abs() < 1e-9 {
        return Err(Cause::told(
            "the face it goes up to runs alongside the boss, so the boss never reaches it",
            "Pick a plane or flat face across the boss's axis, such as the underside of the lid.",
        ));
    }
    let reach = (plane.origin - base).dot(plane.z) / across;
    if reach <= 1e-9 {
        return Err(Cause::told(
            format!(
                "the face it goes up to is {} mm behind the face the boss stands on, so the boss cannot reach it",
                n(-reach)
            ),
            "Pick a face on the side the boss stands out to, or turn on Reverse direction.",
        ));
    }
    if reach - gap <= 1e-9 {
        return Err(Cause::told(
            format!(
                "the face it goes up to is only {} mm from the boss's base, no more than the gap of {} mm",
                n(reach),
                n(gap)
            ),
            "Make the gap smaller, or pick a face further away.",
        ));
    }
    Ok(reach - gap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::{v3, FaceId};
    use std::f64::consts::PI;

    /// A 40 x 40 x 20 block on the Front plane, and a sketch on its top face with a free
    /// point at each of `at`.
    fn block_with_points(at: &[(f64, f64)]) -> (Document, u32) {
        let mut doc = Document::new();
        let mut base = SketchFeature::new(PlaneRef::Front);
        base.sketch.add_rectangle(v2(-20.0, -20.0), v2(20.0, 20.0));
        let base = doc.add_feature(FeatureKind::Sketch(base));
        let ex = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: base,
            end: EndCondition::Blind,
            depth: Dim::Value(20.0),
            op: BodyOp::Boss,
            ..Default::default()
        }));
        let mut sf = SketchFeature::new(PlaneRef::Face(FaceId { feature: ex, index: FaceId::END_CAP }));
        for &(x, y) in at {
            sf.sketch.add_point(v2(x, y));
        }
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        (doc, sk)
    }

    const BLOCK: f64 = 40.0 * 40.0 * 20.0;

    fn exact_volume(st: &BuildState) -> f64 {
        let fine = anvil_brep::tess::TessParams { chord: 1e-4, max_angle: 0.005 };
        st.exact
            .as_ref()
            .expect("the part should still be exact")
            .iter()
            .map(|b| {
                anvil_brep::mass::properties(&anvil_brep::tess::tessellate(b, &fine).expect("tess")).volume
            })
            .sum()
    }

    fn m3_insert(sketch: u32) -> FastenerBossFeature {
        FastenerBossFeature::sized(sketch, Fastening::Insert, Standard::IsoMetric, "M3").expect("M3")
    }

    /// Adds `boss` to `doc` and checks the part is one exact body of `expected` volume.
    fn check(mut doc: Document, boss: FastenerBossFeature, expected: f64) -> (Document, BuildState) {
        doc.add_feature(FeatureKind::FastenerBoss(boss));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert_eq!(st.faceted_from, None, "every face of a boss is exact");
        assert_eq!(st.exact.as_ref().map(Vec::len), Some(1), "the boss joins the part");
        let v = exact_volume(&st);
        assert!((v - expected).abs() / expected < 1e-6, "exact {v} vs {expected}");
        let f = st.body.mass_properties().volume;
        assert!((f - expected).abs() / expected < 2e-3, "faceted {f} vs {expected}");
        (doc, st)
    }

    /// The rebuild error on the boss, which must be the only one.
    fn error_of(mut doc: Document, boss: FastenerBossFeature) -> String {
        let id = doc.add_feature(FeatureKind::FastenerBoss(boss));
        let st = doc.rebuild();
        assert_eq!(st.errors.len(), 1, "{:?}", st.errors);
        let e = st.errors.get(&id).expect("the boss should fail");
        format!("{} {}", e.cause, e.suggestion)
    }

    #[test]
    fn m3_insert_sizes_come_from_the_table() {
        let b = m3_insert(1);
        assert_eq!(b.diameter, Dim::Value(7.2));
        assert_eq!(b.hole_diameter, Dim::Value(4.0));
        assert_eq!(b.hole_depth, Some(Dim::Value(6.7)));
        assert_eq!(b.height, Dim::Value(DEFAULT_HEIGHT));
        assert_eq!(b.draft, Dim::Value(DEFAULT_DRAFT));
        let s = FastenerBossFeature::sized(1, Fastening::Screw, Standard::IsoMetric, "M4").expect("M4");
        assert_eq!(s.diameter, Dim::Value(10.0));
        assert_eq!(s.hole_diameter, Dim::Value(3.3), "the M4 tap drill from the Hole table");
        assert_eq!(s.hole_depth, None, "down to the base");
        let i = FastenerBossFeature::sized(1, Fastening::Insert, Standard::AnsiInch, "#6-32").expect("#6-32");
        assert_eq!((i.diameter, i.hole_diameter), (Dim::Value(8.4), Dim::Value(4.8)));
        assert!(FastenerBossFeature::sized(1, Fastening::Insert, Standard::IsoMetric, "M20").is_none());
    }

    #[test]
    fn straight_insert_boss_on_a_block() {
        let (doc, sk) = block_with_points(&[(0.0, 0.0)]);
        let boss = FastenerBossFeature { draft: Dim::Value(0.0), ..m3_insert(sk) };
        let added = PI * 3.6 * 3.6 * 10.0 - PI * 2.0 * 2.0 * 6.7;
        let (_, st) = check(doc, boss, BLOCK + added);
        let b = st.body.bounds();
        assert!((b.max.z - 30.0).abs() < 1e-9, "top at {}", b.max.z);
    }

    #[test]
    fn drafted_boss_is_a_frustum_and_drafted_hole_narrows() {
        let (doc, sk) = block_with_points(&[(5.0, -5.0)]);
        let boss = FastenerBossFeature { hole_draft: Dim::Value(1.0), ..m3_insert(sk) };
        let (h, d) = (10.0, 6.7);
        let (rt, rb) = (3.6, 3.6 + h * 0.5f64.to_radians().tan());
        let (ht, hb) = (2.0, 2.0 - d * 1.0f64.to_radians().tan());
        let frustum = |a: f64, b: f64, h: f64| PI * h / 3.0 * (a * a + a * b + b * b);
        let added = frustum(rt, rb, h) - frustum(ht, hb, d);
        let sec = boss.resolve(&BTreeMap::new()).expect("resolves");
        assert!((sec.volume(h).expect("volume") - added).abs() < 1e-9);
        check(doc, boss, BLOCK + added);
    }

    #[test]
    fn screw_hole_to_the_base_and_hole_through_into_the_part() {
        let (doc, sk) = block_with_points(&[(0.0, 0.0)]);
        let screw = FastenerBossFeature::sized(sk, Fastening::Screw, Standard::IsoMetric, "M3").expect("M3");
        let boss = FastenerBossFeature { draft: Dim::Value(0.0), ..screw.clone() };
        // M3: 7.5 across, 2.5 tap drill, down to the base.
        let added = PI * (3.75f64.powi(2) - 1.25f64.powi(2)) * 10.0;
        check(doc.clone(), boss.clone(), BLOCK + added);
        // 15 deep: 5 mm into the block below.
        let deep = FastenerBossFeature { hole_depth: Some(Dim::Value(15.0)), ..boss };
        check(doc, deep, BLOCK + added - PI * 1.25 * 1.25 * 5.0);
    }

    #[test]
    fn four_bosses_from_four_points_follow_a_variable() {
        let (mut doc, sk) = block_with_points(&[(-12.0, -12.0), (12.0, -12.0), (12.0, 12.0), (-12.0, 12.0)]);
        doc.variables.push(GlobalVariable { name: "post".into(), expr: "12".into(), comment: String::new() });
        let boss =
            FastenerBossFeature { draft: Dim::Value(0.0), height: Dim::Expr("post".into()), ..m3_insert(sk) };
        let one = PI * 3.6 * 3.6 * 12.0 - PI * 2.0 * 2.0 * 6.7;
        let (_, st) = check(doc, boss, BLOCK + 4.0 * one);
        assert!((st.body.bounds().max.z - 32.0).abs() < 1e-9);
    }

    /// An open box, 40 x 40 x 20 with 2 mm walls, open at the top, and a sketch on its
    /// inside floor with a point in the middle.
    fn shelled_box() -> (Document, u32) {
        let (mut doc, _) = block_with_points(&[]);
        let ex = doc.features[1].id;
        doc.add_feature(FeatureKind::Shell(ShellFeature {
            remove: vec![FaceId { feature: ex, index: FaceId::END_CAP }],
            thickness: Dim::Value(2.0),
        }));
        let floor = Frame { origin: v3(0.0, 0.0, 2.0), x: Vec3::X, y: Vec3::Y, z: Vec3::Z };
        let mut sf = SketchFeature::new(PlaneRef::Fixed(floor));
        sf.sketch.add_point(v2(0.0, 0.0));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        (doc, sk)
    }

    fn rim(z: f64) -> Option<PlaneRef> {
        Some(PlaneRef::Fixed(Frame { origin: v3(0.0, 0.0, z), x: Vec3::X, y: Vec3::Y, z: Vec3::Z }))
    }

    #[test]
    fn up_to_the_rim_of_a_shell_less_a_gap() {
        let (doc, sk) = shelled_box();
        let boss = FastenerBossFeature {
            end: BossEnd::UpToFace,
            target: rim(20.0),
            gap: Dim::Value(0.5),
            draft: Dim::Value(0.0),
            ..m3_insert(sk)
        };
        let shell = BLOCK - 36.0 * 36.0 * 18.0;
        let added = PI * 3.6 * 3.6 * 17.5 - PI * 2.0 * 2.0 * 6.7;
        let (_, st) = check(doc, boss, shell + added);
        // The boss's top stands 0.5 below the rim, 17.5 above the floor.
        let top = st.body.face_at(v3(3.0, 0.0, 19.5), 1e-6);
        assert!(top.is_some(), "the top of the boss is at 19.5");
    }

    #[test]
    fn a_boss_that_cannot_reach_its_face_says_why() {
        let (doc, sk) = shelled_box();
        let up = |target, gap: f64| FastenerBossFeature {
            end: BossEnd::UpToFace,
            target,
            gap: Dim::Value(gap),
            ..m3_insert(sk)
        };
        let e = error_of(doc.clone(), up(rim(-5.0), 0.0));
        assert!(e.contains("7 mm behind the face the boss stands on"), "{e}");
        let e = error_of(doc.clone(), up(rim(20.0), 18.0));
        assert!(e.contains("only 18 mm from the boss's base, no more than the gap of 18 mm"), "{e}");
        let side = Some(PlaneRef::Right);
        let e = error_of(doc.clone(), up(side, 0.0));
        assert!(e.contains("runs alongside the boss"), "{e}");
        let e = error_of(doc.clone(), up(None, 0.0));
        assert!(e.contains("no plane or face is picked"), "{e}");
        let e = error_of(doc, up(rim(20.0), -1.0));
        assert!(e.contains("cannot be less than zero"), "{e}");
    }

    #[test]
    fn impossible_bosses_say_what_to_change() {
        let (doc, sk) = block_with_points(&[(0.0, 0.0)]);
        let cases = [
            (
                FastenerBossFeature { hole_diameter: Dim::Value(7.2), ..m3_insert(sk) },
                "must be narrower than the top",
            ),
            (FastenerBossFeature { diameter: Dim::Value(0.0), ..m3_insert(sk) }, "boss diameter (0 mm)"),
            (FastenerBossFeature { height: Dim::Value(-1.0), ..m3_insert(sk) }, "boss height (-1 mm)"),
            (FastenerBossFeature { hole_depth: Some(Dim::Value(0.0)), ..m3_insert(sk) }, "hole depth (0 mm)"),
            (FastenerBossFeature { draft: Dim::Value(50.0), ..m3_insert(sk) }, "draft (50 degrees)"),
            (
                FastenerBossFeature { hole_draft: Dim::Value(20.0), ..m3_insert(sk) },
                "closes up before its floor",
            ),
        ];
        for (boss, want) in cases {
            let e = error_of(doc.clone(), boss);
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn a_boss_off_the_part_says_so() {
        let (doc, sk) = block_with_points(&[(60.0, 0.0)]);
        let e = error_of(doc, m3_insert(sk));
        assert!(e.contains("the boss at (60, 0, 20) does not touch the part"), "{e}");
    }

    #[test]
    fn a_sketch_without_points_says_so() {
        let (doc, sk) = block_with_points(&[]);
        let e = error_of(doc, m3_insert(sk));
        assert!(e.contains("no points to place bosses at"), "{e}");
    }

    #[test]
    fn bosses_survive_save_and_load() {
        let (mut doc, sk) = shelled_box();
        doc.add_feature(FeatureKind::FastenerBoss(FastenerBossFeature {
            end: BossEnd::UpToFace,
            target: rim(20.0),
            gap: Dim::Value(0.25),
            ..FastenerBossFeature::sized(sk, Fastening::Screw, Standard::AnsiInch, "#6-32").expect("#6-32")
        }));
        let mut back = Document::from_json(&doc.to_json().expect("save")).expect("load");
        assert_eq!(back.features, doc.features);
        let (a, b) = (doc.rebuild(), back.rebuild());
        assert!(a.errors.is_empty(), "{:?}", a.errors);
        assert_eq!(a.body.mass_properties().volume, b.body.mass_properties().volume);
    }
}
