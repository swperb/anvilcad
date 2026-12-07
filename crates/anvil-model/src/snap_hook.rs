//! Snap hooks: springy cantilever arms with a hook at the free end, standing at the points
//! of a sketch, and the strain at the arm's root when it bends past its catch.
//!
//! The behaviour follows the specification in `docs/re/snap-hooks.md`. Each hook is its
//! side section (the arm and the hook, in the plane of the arm's axis and the hook
//! direction) extruded across its width, so every face is a plane and the exact kernel
//! builds it exactly.

use crate::document::*;
use crate::failure::Cause;
use crate::kernel::ExactKernel;
use crate::material::Material;
use crate::rebuild::{apply, BuildState, EXACT};
use crate::refgeom::{num_text as n, value};
use anvil_kernel::build::extrude;
use anvil_kernel::{v2, Frame, Loop2, Profile, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A hook made at every free point of a sketch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapHookFeature {
    /// The sketch whose free points (points that are not the origin and belong to no line,
    /// arc or circle) place the hooks. Each point is the middle of a hook's root, on the
    /// arm's face on the hook side; the arms stand square to the sketch plane.
    pub sketch: u32,
    /// The way the hooks point, degrees in the sketch plane from its X axis towards its Y
    /// axis.
    pub direction: Dim,
    /// From the base of the arm to the underside of the hook: the springing length.
    pub length: Dim,
    /// The arm's thickness in the hook direction at its base.
    pub root_thickness: Dim,
    /// The arm's thickness at the hook; the arm's back face slopes from the root's.
    pub tip_thickness: Dim,
    /// Across the arm.
    pub width: Dim,
    /// How far the hook sticks out beyond the arm: the undercut the arm bends back by.
    pub overhang: Dim,
    /// The slope of the hook's ramp from the arm's axis, degrees.
    pub insertion_angle: Dim,
    /// The slope of the hook's underside from the arm's axis, degrees; 90 holds for good.
    pub retention_angle: Dim,
    /// The flat on the hook's outer face between the underside and the ramp.
    pub lip: Dim,
    /// Stand the hooks on the other side of the sketch plane.
    #[serde(default)]
    pub reverse: bool,
}

/// The length of a new hook, mm.
pub const DEFAULT_LENGTH: f64 = 12.0;
/// The root thickness of a new hook, mm.
pub const DEFAULT_ROOT: f64 = 1.6;
/// The tip thickness of a new hook: half the root's, as the design guide recommends.
pub const DEFAULT_TIP: f64 = 0.8;
/// The width of a new hook, mm.
pub const DEFAULT_WIDTH: f64 = 5.0;
/// The overhang of a new hook, mm.
pub const DEFAULT_OVERHANG: f64 = 1.0;
/// The insertion angle of a new hook, degrees.
pub const DEFAULT_INSERTION: f64 = 30.0;
/// The retention angle of a new hook, degrees: square, a catch that holds.
pub const DEFAULT_RETENTION: f64 = 90.0;
/// The lip of a new hook, mm.
pub const DEFAULT_LIP: f64 = 0.5;

/// The share of the single-snap limit a hook opened and closed often should stay under
/// (`docs/re/snap-hooks.md`, B1).
pub const REPEATED_SHARE: f64 = 0.6;

impl SnapHookFeature {
    /// A hook of the default size at the points of `sketch`, pointing `direction` degrees
    /// from the sketch's X axis.
    pub fn new(sketch: u32, direction: f64) -> SnapHookFeature {
        SnapHookFeature {
            sketch,
            direction: Dim::Value(direction),
            length: Dim::Value(DEFAULT_LENGTH),
            root_thickness: Dim::Value(DEFAULT_ROOT),
            tip_thickness: Dim::Value(DEFAULT_TIP),
            width: Dim::Value(DEFAULT_WIDTH),
            overhang: Dim::Value(DEFAULT_OVERHANG),
            insertion_angle: Dim::Value(DEFAULT_INSERTION),
            retention_angle: Dim::Value(DEFAULT_RETENTION),
            lip: Dim::Value(DEFAULT_LIP),
            reverse: false,
        }
    }

    /// Resolves and checks every dimension.
    pub fn resolve(&self, vars: &BTreeMap<String, f64>) -> Result<HookSection, Cause> {
        let num = |d: &Dim, what: &str| value(d, vars, what);
        let sec = HookSection {
            direction: num(&self.direction, "direction")?,
            length: num(&self.length, "length")?,
            root: num(&self.root_thickness, "root thickness")?,
            tip: num(&self.tip_thickness, "tip thickness")?,
            width: num(&self.width, "width")?,
            overhang: num(&self.overhang, "overhang")?,
            insertion: num(&self.insertion_angle, "insertion angle")?,
            retention: num(&self.retention_angle, "retention angle")?,
            lip: num(&self.lip, "lip height")?,
        };
        sec.check()?;
        Ok(sec)
    }
}

/// A hook's resolved dimensions, in millimetres and degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HookSection {
    pub direction: f64,
    pub length: f64,
    pub root: f64,
    pub tip: f64,
    pub width: f64,
    pub overhang: f64,
    pub insertion: f64,
    pub retention: f64,
    pub lip: f64,
}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

impl HookSection {
    fn check(&self) -> Result<(), Cause> {
        if !self.direction.is_finite() {
            return Err(Cause::told(
                "the hook direction is not a number",
                "Give the direction in degrees, such as 0 or 90.",
            ));
        }
        for (what, v) in [
            ("length", self.length),
            ("root thickness", self.root),
            ("tip thickness", self.tip),
            ("width", self.width),
            ("overhang", self.overhang),
        ] {
            if !positive(v) {
                return Err(Cause::told(
                    format!("the {what} ({} mm) must be greater than zero", n(v)),
                    format!("Give the hook a {what} above 0."),
                ));
            }
        }
        if !(self.lip.is_finite() && self.lip >= 0.0) {
            return Err(Cause::told(
                format!("the lip height ({} mm) cannot be less than zero", n(self.lip)),
                "Give the lip a height of 0 for a sharp hook, or a little more for a stronger tip.",
            ));
        }
        if self.tip > self.root {
            return Err(Cause::told(
                format!(
                    "the arm is thicker at the hook ({} mm) than at its root ({} mm), which strains the root most",
                    n(self.tip),
                    n(self.root)
                ),
                "Make the tip no thicker than the root; half the root is a good start.",
            ));
        }
        if !(self.insertion.is_finite() && self.insertion > 0.0 && self.insertion < 90.0) {
            return Err(Cause::told(
                format!(
                    "the insertion angle ({} degrees) must be more than 0 and less than 90",
                    n(self.insertion)
                ),
                "Use about 30 degrees; at 90 the ramp is flat and the hook cannot be pushed in.",
            ));
        }
        if !(self.retention.is_finite() && self.retention > 0.0 && self.retention <= 90.0) {
            return Err(Cause::told(
                format!(
                    "the retention angle ({} degrees) must be more than 0 and at most 90",
                    n(self.retention)
                ),
                "Use 90 for a hook that holds for good, or about 45 for one that can be pulled apart.",
            ));
        }
        Ok(())
    }

    /// The height of the hook's top above the base of the arm.
    pub fn top(&self) -> f64 {
        let cot = |deg: f64| 1.0 / deg.to_radians().tan();
        self.length + self.overhang * cot(self.retention) + self.lip + self.overhang * cot(self.insertion)
    }

    /// The hook's side section: points `(u, v)` round a closed outline, `u` in the hook
    /// direction from the root's leading edge and `v` up the arm from its base.
    pub fn outline(&self) -> Vec<Vec2> {
        let cot = |deg: f64| 1.0 / deg.to_radians().tan();
        // A 90 degree retention angle's cotangent is about 6e-17, not 0.
        let under = self.overhang * cot(self.retention);
        let under = if under.abs() < 1e-12 { 0.0 } else { under };
        let (l, y) = (self.length, self.overhang);
        let pts = [
            v2(0.0, 0.0),
            v2(0.0, l),
            v2(y, l + under),
            v2(y, l + under + self.lip),
            v2(0.0, self.top()),
            v2(-self.tip, self.top()),
            v2(-self.tip, l),
            v2(-self.root, 0.0),
        ];
        // Drop points that repeat the one before (no lip) or lie on a straight line
        // between their neighbours (an arm of constant thickness).
        let mut out: Vec<Vec2> = Vec::new();
        for p in pts {
            if out.last().is_none_or(|q| (p - *q).length() > 1e-9) {
                out.push(p);
            }
        }
        let mut i = 0;
        while out.len() > 3 && i < out.len() {
            let len = out.len();
            let (a, b, c) = (out[(i + len - 1) % len], out[i], out[(i + 1) % len]);
            if (b - a).cross(c - b).abs() < 1e-12 {
                out.remove(i);
            } else {
                i += 1;
            }
        }
        out
    }

    /// The volume of one hook: its section's area times its width.
    pub fn volume(&self) -> f64 {
        anvil_kernel::profile::polygon_signed_area(&self.outline()).abs() * self.width
    }

    /// The strain at the arm's root when it bends back by the overhang, as a fraction
    /// (0.01 is 1%).
    pub fn root_strain(&self) -> f64 {
        self.overhang * self.root / (deflection_factor(self.tip / self.root) * self.length * self.length)
    }
}

/// The factor `k` in `y = k ε L² / t0` for a rectangular cantilever whose thickness falls
/// linearly from `t0` at the root to `r t0` at the tip, loaded at the tip
/// (`docs/re/snap-hooks.md`, "Strain at the root"): 2/3 for a constant arm, 1.0904 for one
/// tapering to half.
pub fn deflection_factor(r: f64) -> f64 {
    let a = 1.0 - r;
    if a.abs() < 1e-4 {
        // The closed form loses precision as r nears 1; its series there is
        // 2/3 + a/2 + 2a²/5.
        return 2.0 / 3.0 + a / 2.0 + 0.4 * a * a;
    }
    2.0 / (a * a * a) * (-r.ln() - 2.0 * a + 0.5 * (1.0 - r * r))
}

/// How a hook's root strain compares with its material's limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrainCheck {
    /// The root strain, as a fraction.
    pub strain: f64,
    /// The material's yield strain, its yield strength over its modulus, when both are
    /// known.
    pub limit: Option<f64>,
}

/// How a hook's strain sits against its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrainVerdict {
    /// Up to 60% of the limit: fine opened and closed often.
    Repeated,
    /// Up to the limit: fine for one snap.
    Once,
    /// Over the limit.
    TooMuch,
    /// No limit known.
    Unknown,
}

impl StrainCheck {
    pub fn new(section: &HookSection, material: Option<&Material>) -> StrainCheck {
        let limit = material.map(Material::resolved).and_then(|m| {
            let (s, e) = (m.yield_strength, m.elastic_modulus * 1000.0);
            (positive(s) && positive(e)).then_some(s / e)
        });
        StrainCheck { strain: section.root_strain(), limit }
    }

    /// The strain as a share of the limit.
    pub fn ratio(&self) -> Option<f64> {
        self.limit.map(|l| self.strain / l)
    }

    pub fn verdict(&self) -> StrainVerdict {
        match self.ratio() {
            None => StrainVerdict::Unknown,
            Some(r) if r <= REPEATED_SHARE => StrainVerdict::Repeated,
            Some(r) if r <= 1.0 => StrainVerdict::Once,
            Some(_) => StrainVerdict::TooMuch,
        }
    }

    /// One line for the editor: the strain, the limit and what they mean.
    pub fn summary(&self) -> String {
        let pct = |f: f64| format!("{:.2}%", f * 100.0);
        match (self.limit, self.ratio()) {
            (Some(l), Some(r)) => {
                let head = format!(
                    "Root strain {} of the material's {} limit ({:.0}%).",
                    pct(self.strain),
                    pct(l),
                    r * 100.0
                );
                let tail = match self.verdict() {
                    StrainVerdict::Repeated => "Fine for a hook opened and closed often.",
                    StrainVerdict::Once => {
                        "Fine for one snap, but likely to tire if opened often. A longer arm or smaller overhang eases it."
                    }
                    _ => {
                        "Likely to break or take a set. Make the arm longer, the root thinner or the overhang smaller."
                    }
                };
                format!("{head} {tail}")
            }
            _ => format!(
                "Root strain {}. Set the part's material to check it against the material's limit.",
                pct(self.strain)
            ),
        }
    }
}

/// The sketch frame of a hook's sketch, or why it is missing.
fn sketch_frame(doc: &Document, sketch: u32, st: &BuildState) -> Result<Frame, Cause> {
    let lost = || {
        Cause::told(
            "the sketch that places the hooks failed, is suppressed or is missing",
            "Fix or unsuppress that sketch, or edit the hook and place it again.",
        )
    };
    doc.sketch(sketch).ok_or_else(lost)?;
    st.frames.get(&sketch).copied().ok_or_else(lost)
}

impl Document {
    /// Adds one hook at each free point of the hook's sketch; see `docs/re/snap-hooks.md`.
    pub(crate) fn rebuild_snap_hook(
        &self,
        id: u32,
        h: &SnapHookFeature,
        st: &mut BuildState,
    ) -> Result<(), Cause> {
        let frame = sketch_frame(self, h.sketch, st)?;
        let sketch = &self.sketch(h.sketch).ok_or_else(crate::failure::sketch_missing)?.sketch;
        let points = crate::hole::positions(sketch);
        if points.is_empty() {
            return Err(Cause::told(
                "the sketch has no points to place hooks at",
                "Add sketch points where the hooks go, on the face they stand on.",
            ));
        }
        let section = h.resolve(&st.variables)?;
        if st.body.is_empty() {
            return Err(Cause::told(
                "there is no part to stand the hook on",
                "Move the hook after the features that make the part.",
            ));
        }
        let up = if h.reverse { -frame.z } else { frame.z };
        let (s, c) = section.direction.to_radians().sin_cos();
        let out = frame.x * c + frame.y * s;
        let across = out.cross(up);
        let profile = [Profile::new(Loop2::polygon(&section.outline(), 0), vec![])];
        let half = 0.5 * section.width;
        let frames: Vec<Frame> = points
            .iter()
            .map(|p| Frame { origin: frame.origin + frame.x * p.x + frame.y * p.y, x: out, y: up, z: across })
            .collect();

        let floating = |at: Vec3| {
            Cause::told(
                format!(
                    "the hook at ({}, {}, {}) does not touch the part, so it would stand on its own",
                    n(at.x),
                    n(at.y),
                    n(at.z)
                ),
                "Put the hook's sketch point on a face of the part, or turn on Reverse direction if it points away from it.",
            )
        };
        let mut lone = None;
        let done = st.exact_step(id, |bodies| {
            let mut now = bodies.to_vec();
            for f in &frames {
                let before = now.len();
                for t in EXACT.extrude(&profile, f, -half, half, id)? {
                    now = EXACT.combine(&now, &t, BodyOp::Boss)?;
                }
                if now.len() > before {
                    lone = Some(f.origin);
                    return Err("a hook does not touch the part".into());
                }
            }
            Ok(now)
        });
        if let Some(at) = lone {
            return Err(floating(at));
        }
        if !done {
            for f in &frames {
                // The root's middle is on the arm's front face, which may be the part's
                // edge; check the middle of the root's footprint instead.
                let foot = f.origin - f.x * (0.5 * section.root);
                if st.body.face_at(foot, 1e-6).is_none() {
                    return Err(floating(f.origin));
                }
                apply(&mut st.body, &extrude(&profile, f, -half, half, id)?, BodyOp::Boss)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::{v3, FaceId};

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
        st.exact
            .as_ref()
            .expect("the part should still be exact")
            .iter()
            .map(|b| {
                let mesh =
                    anvil_brep::tess::tessellate(b, &anvil_brep::tess::TessParams::default()).expect("tess");
                anvil_brep::mass::properties(&mesh).volume
            })
            .sum()
    }

    /// Adds `hook` to `doc` and checks the part is one exact body of `expected` volume.
    fn check(mut doc: Document, hook: SnapHookFeature, expected: f64) -> BuildState {
        doc.add_feature(FeatureKind::SnapHook(hook));
        let st = doc.rebuild();
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        assert_eq!(st.faceted_from, None, "every face of a hook is exact");
        assert_eq!(st.exact.as_ref().map(Vec::len), Some(1), "the hook joins the part");
        let v = exact_volume(&st);
        assert!((v - expected).abs() / expected < 1e-9, "exact {v} vs {expected}");
        let f = st.body.mass_properties().volume;
        assert!((f - expected).abs() / expected < 1e-9, "faceted {f} vs {expected}");
        st
    }

    /// The rebuild error on the hook, which must be the only one.
    fn error_of(mut doc: Document, hook: SnapHookFeature) -> String {
        let id = doc.add_feature(FeatureKind::SnapHook(hook));
        let st = doc.rebuild();
        assert_eq!(st.errors.len(), 1, "{:?}", st.errors);
        let e = st.errors.get(&id).expect("the hook should fail");
        format!("{} {}", e.cause, e.suggestion)
    }

    #[test]
    fn deflection_factor_matches_the_design_guide() {
        assert!((deflection_factor(1.0) - 2.0 / 3.0).abs() < 1e-12);
        assert!((deflection_factor(0.5) - 1.090_354).abs() < 1e-6, "{}", deflection_factor(0.5));
        // Either side of the series' switch-over agrees with the closed form.
        let near = |r: f64| 2.0 / (1.0 - r).powi(3) * (-r.ln() - 2.0 * (1.0 - r) + 0.5 * (1.0 - r * r));
        assert!((deflection_factor(0.999) - near(0.999)).abs() < 1e-7);
        assert!((deflection_factor(0.99995) - deflection_factor(0.99985)).abs() < 1e-4);
        // The guide's worked example: polycarbonate, 19 long, 2.4 undercut, 3.28 at the
        // root tapering to half, sized for 2% strain.
        let bayer = HookSection {
            direction: 0.0,
            length: 19.0,
            root: 3.28,
            tip: 1.64,
            width: 9.5,
            overhang: 2.4,
            insertion: 30.0,
            retention: 90.0,
            lip: 0.0,
        };
        assert!((bayer.root_strain() - 0.02).abs() < 1e-4, "{}", bayer.root_strain());
    }

    #[test]
    fn default_hook_in_abs_is_fine_to_open_often() {
        let sec = SnapHookFeature::new(1, 0.0).resolve(&BTreeMap::new()).expect("resolves");
        let strain = 1.0 * 1.6 / (deflection_factor(0.5) * 144.0);
        assert!((sec.root_strain() - strain).abs() < 1e-15);
        let abs = Material::library().into_iter().find(|m| m.name == "ABS");
        let check = StrainCheck::new(&sec, abs.as_ref());
        assert!((check.limit.expect("ABS has a limit") - 40.0 / 2200.0).abs() < 1e-15);
        assert!((check.ratio().expect("ratio") - 0.5604).abs() < 1e-4);
        assert_eq!(check.verdict(), StrainVerdict::Repeated);
        assert_eq!(
            check.summary(),
            "Root strain 1.02% of the material's 1.82% limit (56%). Fine for a hook opened and closed often."
        );
        // Shorter, it strains more (as 1 / L^2): 10 mm takes it to 81%, 8 mm to 126%.
        let short = |l: f64| StrainCheck::new(&HookSection { length: l, ..sec }, abs.as_ref()).verdict();
        assert_eq!(short(10.0), StrainVerdict::Once);
        assert_eq!(short(8.0), StrainVerdict::TooMuch);
        let none = StrainCheck::new(&sec, None);
        assert_eq!(none.verdict(), StrainVerdict::Unknown);
        assert!(none.summary().contains("Set the part's material"), "{}", none.summary());
    }

    #[test]
    fn hook_on_a_block_is_its_section_across_its_width() {
        let (doc, sk) = block_with_points(&[(0.0, 0.0)]);
        let hook = SnapHookFeature::new(sk, 0.0);
        // The section by hand: the tapered arm, the hook's square underside and lip, and
        // its ramp back to the arm's front face, then the top of the arm.
        let ramp = 1.0 / 30f64.to_radians().tan();
        let top = 12.0 + 0.5 + ramp;
        let arm = 0.5 * (1.6 + 0.8) * 12.0;
        let head = 0.8 * (top - 12.0) + 1.0 * 0.5 + 0.5 * 1.0 * ramp;
        let sec = hook.resolve(&BTreeMap::new()).expect("resolves");
        assert!((sec.top() - top).abs() < 1e-12);
        assert!((sec.volume() - 5.0 * (arm + head)).abs() < 1e-12, "{}", sec.volume());
        let st = check(doc, hook, BLOCK + 5.0 * (arm + head));
        let b = st.body.bounds();
        assert!((b.max.z - (20.0 + top)).abs() < 1e-9, "top at {}", b.max.z);
        // Pointing along X: the hook's tip is 1 beyond the point, the root 1.6 behind it,
        // and it is 5 wide.
        assert!((b.max.x - 20.0).abs() < 1e-9, "the block's own side");
        let tip = st.body.face_at(v3(1.0, 0.0, 32.25), 1e-6);
        assert!(tip.is_some(), "the lip's face is at x = 1");
        assert!(st.body.face_at(v3(-1.2, 0.0, 26.0), 1e-6).is_some(), "the arm's sloping back");
        assert!(st.body.face_at(v3(-0.5, 2.5, 25.0), 1e-6).is_some(), "the side at y = 2.5");
    }

    #[test]
    fn hooks_point_their_own_way_and_releasable_hooks_slope_under() {
        // Two points, pointing along +Y, with a 45 degree underside and no lip.
        let (doc, sk) = block_with_points(&[(-10.0, 0.0), (10.0, 0.0)]);
        let hook = SnapHookFeature {
            direction: Dim::Value(90.0),
            retention_angle: Dim::Value(45.0),
            lip: Dim::Value(0.0),
            tip_thickness: Dim::Value(1.6),
            ..SnapHookFeature::new(sk, 0.0)
        };
        let ramp = 1.0 / 30f64.to_radians().tan();
        // Constant arm 1.6 x (12 + 1 + ramp), plus the triangle-ish head: the quadrilateral
        // (0,12) (1,13) (0,13+ramp), a triangle of base 1 + ramp along the arm, 1 out.
        let area = 1.6 * (13.0 + ramp) + 0.5 * (1.0 + ramp) * 1.0;
        let sec = hook.resolve(&BTreeMap::new()).expect("resolves");
        assert_eq!(sec.outline().len(), 6, "a constant arm with no lip has six corners");
        assert!((sec.volume() - 5.0 * area).abs() < 1e-12);
        let st = check(doc, hook, BLOCK + 2.0 * 5.0 * area);
        let b = st.body.bounds();
        assert!((b.max.y - 20.0).abs() < 1e-9);
        assert!(st.body.face_at(v3(-10.0, 0.5, 32.5), 1e-6).is_some(), "the sloped underside");
    }

    #[test]
    fn impossible_hooks_say_what_to_change() {
        let (doc, sk) = block_with_points(&[(0.0, 0.0)]);
        let base = SnapHookFeature::new(sk, 0.0);
        let cases = [
            (
                SnapHookFeature { tip_thickness: Dim::Value(2.0), ..base.clone() },
                "thicker at the hook (2 mm)",
            ),
            (SnapHookFeature { width: Dim::Value(0.0), ..base.clone() }, "width (0 mm) must be greater"),
            (SnapHookFeature { length: Dim::Value(-3.0), ..base.clone() }, "length (-3 mm)"),
            (SnapHookFeature { lip: Dim::Value(-0.1), ..base.clone() }, "lip height (-0.1 mm)"),
            (SnapHookFeature { insertion_angle: Dim::Value(90.0), ..base.clone() }, "insertion angle (90"),
            (SnapHookFeature { retention_angle: Dim::Value(100.0), ..base.clone() }, "retention angle (100"),
        ];
        for (hook, want) in cases {
            let e = error_of(doc.clone(), hook);
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn a_hook_off_the_part_or_without_points_says_so() {
        let (doc, sk) = block_with_points(&[(60.0, 0.0)]);
        let e = error_of(doc, SnapHookFeature::new(sk, 0.0));
        assert!(e.contains("the hook at (60, 0, 20) does not touch the part"), "{e}");
        let (doc, sk) = block_with_points(&[]);
        let e = error_of(doc, SnapHookFeature::new(sk, 0.0));
        assert!(e.contains("no points to place hooks at"), "{e}");
    }

    #[test]
    fn hooks_survive_save_and_load() {
        let (mut doc, sk) = block_with_points(&[(5.0, 5.0)]);
        doc.variables.push(GlobalVariable { name: "arm".into(), expr: "14".into(), comment: String::new() });
        doc.add_feature(FeatureKind::SnapHook(SnapHookFeature {
            length: Dim::Expr("arm".into()),
            reverse: false,
            ..SnapHookFeature::new(sk, 180.0)
        }));
        let mut back = Document::from_json(&doc.to_json().expect("save")).expect("load");
        assert_eq!(back.features, doc.features);
        let (a, b) = (doc.rebuild(), back.rebuild());
        assert!(a.errors.is_empty(), "{:?}", a.errors);
        assert_eq!(a.body.mass_properties().volume, b.body.mass_properties().volume);
        assert!((a.body.bounds().max.z - (20.0 + 14.0 + 0.5 + 3f64.sqrt())).abs() < 1e-9);
    }
}
