//! Regenerates the part from its feature tree.
//!
//! A failing feature records an error and is skipped; later features still rebuild where
//! they can, so one bad dimension never destroys the whole model.
//!
//! Two kernels work together. While every feature so far is one the exact kernel
//! ([`anvil_brep`]) can build (extrudes, cuts, patterns, fillets and chamfers on straight
//! edges between flat faces), the part is built exactly and the faceted body is
//! regenerated from the exact result. The first feature the exact kernel cannot build
//! (or declines) hands over to the faceted kernel, which carries on as before. A feature
//! is never built worse than the faceted kernel alone would build it.

use crate::document::*;
use crate::failure::{mm, Cause};
use crate::kernel::{self, ExactKernel};
use crate::refgeom::value;
use anvil_kernel::blend::{blend_edges, check_fit, BlendError, EdgeTreatment};
use anvil_kernel::build::revolve;
use anvil_kernel::shell::shell;
use anvil_kernel::{FaceId, FaceTag, Frame, MassProperties, Polygon, Solid, SurfaceKind, Vec3};
use anvil_sketch::SolveResult;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The exact kernel the rebuild builds on (see [`crate::kernel`]).
pub(crate) type Exact = crate::exact::Brep;
pub(crate) const EXACT: Exact = crate::exact::Brep;
/// One of the exact kernel's bodies.
pub type ExactBody = <Exact as ExactKernel>::Body;

#[derive(Default, Clone)]
pub struct BuildState {
    pub body: Solid,
    /// Placement of every sketch and reference plane, keyed by feature id.
    pub frames: HashMap<u32, Frame>,
    pub sketch_status: HashMap<u32, SolveResult>,
    /// Why each failed feature failed, keyed by feature id.
    pub errors: HashMap<u32, crate::failure::FeatureError>,
    pub variables: BTreeMap<String, f64>,
    pub variable_errors: BTreeMap<String, String>,
    /// The tool body each solid feature contributed, used by patterns.
    pub(crate) tools: HashMap<u32, (Solid, BodyOp)>,
    /// Exact bodies, while every feature so far was built exactly.
    pub exact: Option<Vec<ExactBody>>,
    /// Features that were built on the exact kernel.
    pub exact_features: BTreeSet<u32>,
    /// The first feature that moved the part to the faceted kernel, and why.
    pub faceted_from: Option<(u32, String)>,
    /// The exact tool bodies each solid feature contributed, used by patterns.
    pub(crate) exact_tools: HashMap<u32, (Vec<ExactBody>, BodyOp)>,
    /// Reference axes (a point and a unit direction), keyed by feature id.
    pub axes: HashMap<u32, (Vec3, Vec3)>,
    /// Reference points, keyed by feature id.
    pub points: HashMap<u32, Vec3>,
    /// The name of each exact body, in the same order as `exact`.
    pub body_names: Vec<crate::bodies::BodyRef>,
    /// The exact bodies set aside while feature `.0`, which the exact kernel refused, is
    /// tried on the faceted kernel. If that fails too, the part goes back to them, so one
    /// failed feature does not move every later one to the faceted kernel.
    /// The faceted body from then is kept too, in case the faceted attempt changed it
    /// before failing.
    parked: Option<(u32, Vec<ExactBody>, Solid)>,
    /// How the sheet lies flat, recorded by the sheet-metal features (see
    /// [`crate::flat_pattern`]).
    pub(crate) flat: crate::flat_pattern::FlatModel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MassReport {
    pub props: MassProperties,
    /// Grams, when a material is assigned.
    pub mass: Option<f64>,
    /// Inertia tensor about the centre of mass, g mm^2, when a material is assigned.
    pub inertia: Option<[[f64; 3]; 3]>,
    /// Principal moments of inertia about the centre of mass, g mm^2, smallest first.
    pub principal: Option<[f64; 3]>,
}

impl BuildState {
    pub fn mass_report(&self, doc: &Document) -> MassReport {
        let props = self.body.mass_properties();
        let material = doc.material.as_ref().map(|m| m.resolved());
        let inertia = material.as_ref().map(|m| {
            let unit = second_moments(&self.body, props.centroid);
            // g/cm^3 to g/mm^3.
            let rho = m.density / 1000.0;
            unit.map(|row| row.map(|v| v * rho))
        });
        MassReport {
            props,
            mass: material.as_ref().map(|m| m.mass_of(props.volume)),
            inertia,
            principal: inertia.map(principal_moments),
        }
    }
}

/// Inertia tensor of the body about `c` for unit density, by summing the signed
/// tetrahedra each boundary triangle makes with `c`.
fn second_moments(body: &Solid, c: Vec3) -> [[f64; 3]; 3] {
    // Integrals of x^2, y^2, z^2, xy, yz, zx over the volume, relative to c.
    let mut m = [0.0f64; 6];
    for p in &body.polygons {
        let v0 = p.verts[0] - c;
        for i in 1..p.verts.len() - 1 {
            let (a, b, d) = (v0, p.verts[i] - c, p.verts[i + 1] - c);
            let vol = a.dot(b.cross(d)) / 6.0;
            let (x, y, z) = ([a.x, b.x, d.x], [a.y, b.y, d.y], [a.z, b.z, d.z]);
            let sq = |u: [f64; 3]| {
                u[0] * u[0] + u[1] * u[1] + u[2] * u[2] + u[0] * u[1] + u[0] * u[2] + u[1] * u[2]
            };
            let pr = |u: [f64; 3], w: [f64; 3]| {
                2.0 * (u[0] * w[0] + u[1] * w[1] + u[2] * w[2])
                    + u[0] * w[1]
                    + u[1] * w[0]
                    + u[0] * w[2]
                    + u[2] * w[0]
                    + u[1] * w[2]
                    + u[2] * w[1]
            };
            m[0] += vol / 10.0 * sq(x);
            m[1] += vol / 10.0 * sq(y);
            m[2] += vol / 10.0 * sq(z);
            m[3] += vol / 20.0 * pr(x, y);
            m[4] += vol / 20.0 * pr(y, z);
            m[5] += vol / 20.0 * pr(z, x);
        }
    }
    let [xx, yy, zz, xy, yz, zx] = m;
    // Products that are zero by symmetry come out as rounding noise; show them as zero.
    let scale = xx.abs().max(yy.abs()).max(zz.abs());
    let clean = |v: f64| if v.abs() < 1e-9 * scale { 0.0 } else { v };
    let (xy, yz, zx) = (clean(xy), clean(yz), clean(zx));
    [[yy + zz, -xy, -zx], [-xy, xx + zz, -yz], [-zx, -yz, xx + yy]]
}

/// Eigenvalues of a symmetric 3x3 matrix by Jacobi rotations, smallest first.
fn principal_moments(t: [[f64; 3]; 3]) -> [f64; 3] {
    let mut a = t;
    for _ in 0..50 {
        let (mut p, mut q, mut big) = (0, 1, 0.0);
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            if a[i][j].abs() > big {
                (p, q, big) = (i, j, a[i][j].abs());
            }
        }
        let scale = a[0][0].abs() + a[1][1].abs() + a[2][2].abs();
        if big <= 1e-15 * scale.max(1e-300) {
            break;
        }
        let theta = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
        let (s, c) = theta.sin_cos();
        let mut r = [[0.0; 3]; 3];
        for (k, row) in r.iter_mut().enumerate() {
            row[k] = 1.0;
        }
        r[p][p] = c;
        r[q][q] = c;
        r[p][q] = s;
        r[q][p] = -s;
        // a = r^T a r
        let mut ar = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                ar[i][j] = (0..3).map(|k| a[i][k] * r[k][j]).sum();
            }
        }
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] = (0..3).map(|k| r[k][i] * ar[k][j]).sum();
            }
        }
    }
    let mut e = [a[0][0], a[1][1], a[2][2]];
    e.sort_by(f64::total_cmp);
    e
}

/// Builds a solid from imported triangles. Each imported face keeps its own face id so
/// later sketches can attach to it.
fn imported_solid(id: u32, ib: &ImportedBodyFeature) -> Result<Solid, Cause> {
    let reimport = "Import the file again; if it keeps failing, report it with the file attached.";
    let n = ib.vertices.len();
    let v = |i: u32| -> Result<Vec3, Cause> {
        ib.vertices.get(i as usize).map(|p| Vec3 { x: p[0], y: p[1], z: p[2] }).ok_or_else(|| {
            Cause::detailed(
                "the imported body is damaged: a triangle uses a corner the body does not have",
                reimport,
                format!("vertex {i} of {n}"),
            )
        })
    };
    let mut polys = Vec::new();
    for (fi, face) in ib.faces.iter().enumerate() {
        let tag = FaceTag {
            id: FaceId { feature: id, index: fi as u32 },
            surface: if face.planar { SurfaceKind::Plane } else { SurfaceKind::Other },
        };
        for t in &face.triangles {
            polys.extend(Polygon::new(vec![v(t[0])?, v(t[1])?, v(t[2])?], tag));
        }
    }
    if polys.is_empty() {
        return Err(Cause::told("the imported body has no faces", reimport));
    }
    Ok(Solid::new(polys))
}

impl BuildState {
    /// Runs one feature on the exact kernel. On success the faceted body is regenerated
    /// from the exact result and `true` is returned. On failure the part moves to the
    /// faceted kernel for good and the caller builds the feature there.
    pub(crate) fn exact_step(
        &mut self,
        id: u32,
        build: impl FnOnce(&[ExactBody]) -> Result<Vec<ExactBody>, String>,
    ) -> bool {
        let Some(bodies) = self.exact.as_ref() else {
            return false;
        };
        let result = build(bodies).and_then(|new| {
            let body = EXACT.faceted(&new)?;
            Ok((new, body))
        });
        match result {
            Ok((new, body)) => {
                self.body_names = crate::bodies::rename(&self.body_names, bodies, &new, id);
                self.exact = Some(new);
                self.body = body;
                self.exact_features.insert(id);
                true
            }
            Err(reason) => {
                if let Some(bodies) = self.exact.take() {
                    self.parked = Some((id, bodies, self.body.clone()));
                    self.faceted_from = Some((id, reason));
                }
                false
            }
        }
    }

    /// Why feature `id`, which only the exact kernel builds, failed: the exact kernel's
    /// own reason when it was this feature that left it, or that an earlier one did.
    ///
    /// `what` names the kind ("conic rho fillets"), `size` the size asked for (("radius",
    /// 5.0) in mm) and `plain` the kind the faceted kernel can build instead.
    fn needs_exact(
        &self,
        id: u32,
        what: &str,
        (size, asked): (&str, f64),
        plain: &str,
        name_of: impl Fn(u32) -> String,
    ) -> Cause {
        match &self.faceted_from {
            // The exact kernel refused this very feature. Its reason is kernel text, so it
            // goes under Details; the message says what was asked for.
            Some((from, reason)) if *from == id => Cause::detailed(
                format!(
                    "{what} are built only on the exact kernel, and it could not build this one with a {size} of {} mm",
                    mm(asked)
                ),
                format!(
                    "Try a smaller {size} or fewer edges, pick its edges again, or use {plain}, which the faceted kernel can also build."
                ),
                reason.clone(),
            ),
            Some((from, _)) => {
                let from = name_of(*from);
                Cause::told(
                    format!("{what} are built only on the exact kernel, and the part left it at {from}"),
                    format!("Fix or suppress {from}, move this feature before it, or use {plain}."),
                )
            }
            None => Cause::told(
                format!("{what} need the exact kernel"),
                format!("Use {plain}, which the faceted kernel can also build."),
            ),
        }
    }

    /// Moves the part to the faceted kernel for good, from feature `id`.
    pub(crate) fn leave_exact_for(&mut self, id: u32, reason: &str) {
        self.leave_exact(id, reason.into());
    }

    fn leave_exact(&mut self, id: u32, reason: String) {
        if self.exact.take().is_some() {
            self.faceted_from = Some((id, reason));
        }
    }
}

/// Passes on the exact kernel's reason for refusing a blend, and keeps in `keep`, as the
/// cause to give if no kernel builds the blend, a refusal that says it is too large: the
/// edge it does not fit, the size asked for and the largest that fits there. A limit the
/// kernel cannot tell is given as 0, which the message leaves out.
fn keep_too_large(e: kernel::BlendRefusal, keep: &mut Option<Cause>) -> String {
    if let kernel::BlendRefusal::TooLarge { edge, size, limit } = e {
        *keep = Some(BlendError::TooLarge { edges: vec![edge], size, limit: limit.unwrap_or(0.0) }.into());
    }
    e.to_string()
}

/// Combines `tool` with the faceted body: a boss adds it, a cut takes it away.
pub(crate) fn apply(body: &mut Solid, tool: &Solid, op: BodyOp) -> Result<(), Cause> {
    match op {
        BodyOp::Boss => *body = body.union(tool),
        BodyOp::Cut => {
            if body.is_empty() {
                return Err(no_body_to_cut());
            }
            *body = body.subtract(tool);
        }
    }
    Ok(())
}

/// A cut placed before anything has made a body.
pub(crate) fn no_body_to_cut() -> Cause {
    Cause::told(
        "there is no body to cut",
        "Move the cut after a feature that makes a body, or make it a boss.",
    )
}

impl Document {
    /// The frame of a plane or flat face that a sketch or feature is placed on.
    pub(crate) fn resolve_plane(&self, p: &PlaneRef, st: &BuildState) -> Result<Frame, Cause> {
        if let Some(f) = p.standard_frame() {
            return Ok(f);
        }
        let name = |id: u32| self.feature(id).map(|f| f.name.clone());
        match *p {
            PlaneRef::Face(fid) => st.body.planar_face_frame(fid).ok_or_else(|| {
                let made_by = name(fid.feature).map_or(String::new(), |n| format!(", made by {n},"));
                Cause::told(
                    format!("the face it is placed on{made_by} no longer exists or is not flat"),
                    "Edit it and pick a flat face or a plane again; an earlier change may have removed or curved the face.",
                )
            }),
            PlaneRef::Feature(id) => st.frames.get(&id).copied().ok_or_else(|| match name(id) {
                Some(n) => Cause::told(
                    format!("the plane {n} it is placed on failed or is suppressed"),
                    format!("Fix or unsuppress {n}, or pick another plane."),
                ),
                None => Cause::told(
                    "the plane it is placed on has been deleted",
                    "Edit it and pick another plane, or undo the deletion.",
                ),
            }),
            // Every other plane is a standard one, answered above.
            _ => Err(Cause::told(
                "the plane it is placed on is not valid",
                "Edit it and pick the plane again.",
            )),
        }
    }

    /// Rebuilds every feature up to the rollback bar. Sketches are solved in place.
    pub fn rebuild(&mut self) -> BuildState {
        let mut st = BuildState { exact: Some(Vec::new()), ..BuildState::default() };
        let (vars, verrs) = self.evaluate_variables();
        st.variables = vars;
        st.variable_errors = verrs.into_iter().map(|(k, v)| (k, v.to_string())).collect();

        let limit = self.rollback.unwrap_or(usize::MAX).min(self.features.len());
        for i in 0..limit {
            if self.features[i].suppressed {
                continue;
            }
            let id = self.features[i].id;
            let result = self.rebuild_feature(i, &mut st);
            let parked = st.parked.take();
            if let Err(cause) = result {
                // Refused by the exact kernel and failed on the faceted one as well: the
                // feature adds nothing, so the part stays exact.
                if let Some((_, bodies, body)) = parked.filter(|(pid, ..)| *pid == id) {
                    st.exact = Some(bodies);
                    st.body = body;
                    st.faceted_from = None;
                }
                let f = &self.features[i];
                st.errors.insert(id, crate::failure::explain(&f.name, &f.kind, cause));
            }
        }
        st
    }

    fn rebuild_feature(&mut self, i: usize, st: &mut BuildState) -> Result<(), Cause> {
        let id = self.features[i].id;
        let kind = self.features[i].kind.clone();
        let num = |d: &Dim, what: &str| value(d, &st.variables, what);
        match kind {
            FeatureKind::Sketch(sf) => {
                let frame = self.resolve_plane(&sf.plane, st)?;
                let mut sketch = sf.sketch.clone();
                for d in &sf.driven {
                    let v = crate::equations::eval(&d.expr, &|n| st.variables.get(n).copied())
                        .map_err(|e| {
                            Cause::told(
                                format!("the equation {} of one of its dimensions cannot be worked out: {e}", d.expr.trim()),
                                "Edit the sketch and fix that dimension's equation, or define the variables it uses in Equations.",
                            )
                        })?;
                    if let Some(c) = sketch.constraints.get_mut(d.constraint) {
                        c.set_value(v);
                    }
                }
                let res = sketch.solve();
                let ok = res.converged;
                st.sketch_status.insert(id, res);
                if let Some(s) = self.sketch_mut(id) {
                    s.sketch = sketch;
                }
                if !ok {
                    let n = st.sketch_status.get(&id).map_or(0, |r| r.unsatisfied.len());
                    return Err(match n {
                        0 => Cause::told(
                            "its relations and dimensions cannot all be met",
                            "Edit the sketch and remove or change a relation or dimension; undo the last change if it caused this.",
                        ),
                        n => Cause::told(
                            if n == 1 {
                                "it is over defined: 1 relation or dimension conflicts with the others".to_string()
                            } else {
                                format!("it is over defined: {n} relations or dimensions conflict")
                            },
                            "Edit the sketch: the conflicting relations and the geometry they hold are shown in red; delete one or turn a dimension into a reference dimension.",
                        ),
                    });
                }
                st.frames.insert(id, frame);
            }
            FeatureKind::Plane(pf) => self.rebuild_plane(id, &pf, st)?,
            FeatureKind::Axis(a) => self.rebuild_axis(id, &a, st)?,
            FeatureKind::Point(p) => self.rebuild_point(id, &p, st)?,
            FeatureKind::CoordSys(c) => self.rebuild_coordsys(id, &c, st)?,
            FeatureKind::Extrude(ef) => {
                let plan = self.plan_extrude(&ef, st)?;
                let tool = plan.faceted(id)?;
                let mut exact_tools = None;
                let separate = ef.op == BodyOp::Boss && !ef.merge;
                let done = st.exact_step(id, |bodies| {
                    let tools = plan.exact(id)?;
                    let mut out = bodies.to_vec();
                    for t in &tools {
                        if separate {
                            out.push(t.clone());
                        } else {
                            out = EXACT.combine(&out, t, ef.op)?;
                        }
                    }
                    exact_tools = Some(tools);
                    Ok(out)
                });
                if done {
                    if let Some(t) = exact_tools {
                        st.exact_tools.insert(id, (t, ef.op));
                    }
                } else if separate {
                    st.body = Solid::new(st.body.polygons.iter().chain(&tool.polygons).cloned().collect());
                } else {
                    apply(&mut st.body, &tool, ef.op)?;
                }
                st.tools.insert(id, (tool, ef.op));
            }
            FeatureKind::Draft(d) => self.rebuild_draft(id, &d, st)?,
            FeatureKind::Dome(d) => self.rebuild_dome(id, &d, st)?,
            FeatureKind::Loft(l) => self.rebuild_loft(id, &l, st)?,
            FeatureKind::Combine(c) => self.rebuild_combine(id, &c, st)?,
            FeatureKind::Rib(r) => self.rebuild_rib(id, &r, st)?,
            FeatureKind::FastenerBoss(b) => self.rebuild_fastener_boss(id, &b, st)?,
            FeatureKind::BaseFlange(b) => self.rebuild_base_flange(id, &b, st)?,
            FeatureKind::Flange(f) => self.rebuild_flange(id, &f, st)?,
            FeatureKind::Hem(h) => self.rebuild_hem(id, &h, st)?,
            FeatureKind::MoveCopy(m) => self.rebuild_move_copy(id, &m, st)?,
            FeatureKind::DeleteBody(d) => self.rebuild_delete_body(id, &d, st)?,
            FeatureKind::Split(sp) => self.rebuild_split(id, &sp, st)?,
            FeatureKind::Scale(sc) => self.rebuild_scale(id, &sc, st)?,
            FeatureKind::Sweep(sw) => {
                let plan = self.plan_sweep(&sw, st)?;
                let tool = plan.faceted(id)?;
                let mut exact_tools = None;
                let done = st.exact_step(id, |bodies| {
                    let tools = plan.exact(id)?;
                    let mut out = bodies.to_vec();
                    for t in &tools {
                        out = EXACT.combine(&out, t, sw.op)?;
                    }
                    exact_tools = Some(tools);
                    Ok(out)
                });
                if done {
                    if let Some(t) = exact_tools {
                        st.exact_tools.insert(id, (t, sw.op));
                    }
                } else {
                    apply(&mut st.body, &tool, sw.op)?;
                }
                st.tools.insert(id, (tool, sw.op));
            }
            FeatureKind::Revolve(rf) => {
                if rf.flip_side {
                    return Err(Cause::told(
                        "Flip side to cut is not available for revolves yet",
                        "Turn off Flip side to cut, and revolve the region to remove instead.",
                    ));
                }
                let plan = self.plan_revolve(&rf, st)?;
                let tool = plan.faceted(id)?;
                let mut exact_tools = None;
                let done = st.exact_step(id, |bodies| {
                    let tools = plan.exact(id)?;
                    let mut out = bodies.to_vec();
                    for t in &tools {
                        out = EXACT.combine(&out, t, rf.op)?;
                    }
                    exact_tools = Some(tools);
                    Ok(out)
                });
                if done {
                    if let Some(t) = exact_tools {
                        st.exact_tools.insert(id, (t, rf.op));
                    }
                } else {
                    apply(&mut st.body, &tool, rf.op)?;
                }
                st.tools.insert(id, (tool, rf.op));
            }
            FeatureKind::LinearPattern(pf) => self.rebuild_linear_pattern(id, &pf, st)?,
            FeatureKind::CircularPattern(pf) => self.rebuild_circular_pattern(id, &pf, st)?,
            FeatureKind::Mirror(m) => self.rebuild_mirror(id, &m, st)?,
            FeatureKind::SketchPattern(sp) => self.rebuild_sketch_pattern(id, &sp, st)?,
            FeatureKind::ImportedBody(ib) => {
                let mesh = imported_solid(id, &ib)?;
                match &ib.exact {
                    Some(exact) => {
                        let mut body = exact.clone();
                        body.set_owner(id);
                        let adds = ib.adds;
                        if st.exact_step(id, |bodies| {
                            Ok(if adds { bodies.iter().cloned().chain([body]).collect() } else { vec![body] })
                        }) {
                            return Ok(());
                        }
                    }
                    None => st.leave_exact(id, "imported bodies without exact geometry are meshes".into()),
                }
                // Bodies from one file stay separate, as in a multibody part, and sheets
                // are not closed, so they are appended rather than combined by a boolean.
                st.body = if ib.adds && !st.body.is_empty() {
                    let mut polys = st.body.polygons.clone();
                    polys.extend(mesh.polygons);
                    Solid::new(polys)
                } else {
                    mesh
                };
            }
            FeatureKind::Fillet(f) => {
                use kernel::Round;
                let radius = num(&f.radius, "radius")?;
                let round = match &f.profile {
                    FilletProfile::Circular => Round::Circular,
                    FilletProfile::ConicRho { rho } => Round::ConicRho(num(rho, "rho")?),
                    FilletProfile::ConicRadius { radius: r } => Round::ConicRadius(num(r, "conic radius")?),
                    FilletProfile::CurvatureContinuous => Round::CurvatureContinuous,
                };
                let fillet = kernel::Blend::Fillet { radius, round };
                if let Some(var) = &f.variable {
                    return self.build_variable(
                        id,
                        st,
                        &f.edges,
                        fillet,
                        var,
                        f.tangent_propagation,
                        "variable fillets",
                    );
                }
                let mut too_large = None;
                if st.exact_step(id, |b| {
                    EXACT
                        .blend(b, &f.edges, fillet, f.tangent_propagation, id)
                        .map_err(|e| keep_too_large(e, &mut too_large))
                }) {
                    return Ok(());
                }
                if f.profile != FilletProfile::Circular {
                    // Only the exact kernel builds this profile, but a round of any profile
                    // touches the faces where a ball of its radius would, so the faceted
                    // kernel can still say whether it fits and how large a round does, as
                    // it does for a circular fillet (#200).
                    if let Err(e @ BlendError::TooLarge { .. }) =
                        check_fit(&st.body, &f.edges, EdgeTreatment::Fillet { radius })
                    {
                        return Err(e.into());
                    }
                    // The faceted kernel's mesh may fit where the exact faces do not (a
                    // curved face's facets cut its corners); the exact kernel then names
                    // the edge.
                    if let Some(cause) = too_large {
                        return Err(cause);
                    }
                    let name_of = |f: u32| self.feature(f).map(|f| f.name.clone()).unwrap_or_default();
                    let what = format!("{} fillets", f.profile.label().to_lowercase());
                    let size = ("radius", radius);
                    return Err(st.needs_exact(id, &what, size, "a circular fillet", name_of));
                }
                st.body = blend_edges(&st.body, &f.edges, EdgeTreatment::Fillet { radius }, id)?;
            }
            FeatureKind::Chamfer(c) => {
                use kernel::Blend;
                let distance = num(&c.distance, "distance")?;
                let treatment = match &c.kind {
                    ChamferKind::EqualDistance => Blend::Chamfer(distance),
                    ChamferKind::OffsetFace => Blend::ChamferOffset(distance),
                    ChamferKind::AngleDistance { angle, flip } => Blend::ChamferAngle {
                        distance,
                        angle: num(angle, "angle")?.to_radians(),
                        flip: *flip,
                    },
                };
                if let Some(var) = &c.variable {
                    if matches!(c.kind, ChamferKind::AngleDistance { .. }) {
                        return Err(Cause::told(
                            "an angle-and-distance chamfer cannot have a variable size",
                            "Turn off Variable size, or choose Equal distance or Offset face.",
                        ));
                    }
                    return self.build_variable(
                        id,
                        st,
                        &c.edges,
                        treatment,
                        var,
                        c.tangent_propagation,
                        "variable chamfers",
                    );
                }
                let mut too_large = None;
                if st.exact_step(id, |b| {
                    EXACT
                        .blend(b, &c.edges, treatment, c.tangent_propagation, id)
                        .map_err(|e| keep_too_large(e, &mut too_large))
                }) {
                    return Ok(());
                }
                if c.kind != ChamferKind::EqualDistance {
                    // Only the exact kernel builds this kind, so its refusal is the one
                    // to give: the edge it does not fit, and how large a chamfer does.
                    if let Some(cause) = too_large {
                        return Err(cause);
                    }
                    let name_of = |f: u32| self.feature(f).map(|f| f.name.clone()).unwrap_or_default();
                    let what = format!("{} chamfers", c.kind.label().to_lowercase());
                    let size = ("distance", distance);
                    return Err(st.needs_exact(id, &what, size, "an equal-distance chamfer", name_of));
                }
                st.body = blend_edges(&st.body, &c.edges, EdgeTreatment::Chamfer { distance }, id)?;
            }
            FeatureKind::Shell(s) => {
                let thickness = num(&s.thickness, "thickness")?;
                if !st.exact_step(id, |bodies| EXACT.shell(bodies, &s.remove, thickness, id)) {
                    st.body = shell(&st.body, &s.remove, thickness, id)?;
                }
            }
            FeatureKind::Hole(h) => self.rebuild_hole(id, &h, st)?,
        }
        Ok(())
    }

    /// Builds a variable fillet or chamfer (`what` names it in messages) on the exact
    /// kernel, which is the only one that builds them: never at one size instead.
    #[allow(clippy::too_many_arguments)]
    fn build_variable(
        &self,
        id: u32,
        st: &mut BuildState,
        edges: &[anvil_kernel::EdgeRef],
        blend: kernel::Blend,
        var: &crate::variable_size::VariableSize,
        propagate: bool,
        what: &str,
    ) -> Result<(), Cause> {
        let mut stations = Vec::new();
        for s in var.stations.iter() {
            // A point left blank follows its neighbours: it is not sent at all.
            let Some(d) = &s.size else { continue };
            let size = value(d, &st.variables, "variable size")?;
            if !(size.is_finite() && size > 0.0) {
                return Err(Cause::told(
                    format!("a size of {} mm on one of its vertices or points is not more than 0 mm", mm(size)),
                    "Edit the feature and give every vertex a size more than 0 mm; a point may be left blank.",
                ));
            }
            stations.push(kernel::SizeAt { edge: s.edge, from: s.from, fraction: s.percent / 100.0, size });
        }
        let law = kernel::VariableLaw { stations, smooth: var.smooth };
        if let Some(lost) = st.exact.as_ref().and_then(|b| crate::variable_size::lost_station(b, &law)) {
            return Err(Cause::told(
                lost,
                "Edit the feature: pick its edges again and set the sizes at their vertices and points.",
            ));
        }
        let mut too_large = None;
        if st.exact_step(id, |b| {
            EXACT
                .blend_variable(b, edges, blend, &law, propagate, id)
                .map_err(|e| keep_too_large(e, &mut too_large))
        }) {
            return Ok(());
        }
        if let Some(cause) = too_large {
            return Err(cause);
        }
        let largest = law.stations.iter().map(|s| s.size).fold(0.0, f64::max);
        let name_of = |f: u32| self.feature(f).map(|f| f.name.clone()).unwrap_or_default();
        Err(st.needs_exact(id, what, ("largest size", largest), "one size along the edges", name_of))
    }

    /// Cuts one hole at each free point of the hole's sketch. Each hole is its section
    /// turned about the hole's axis; see `docs/re/hole-wizard.md`.
    fn rebuild_hole(&self, id: u32, h: &crate::hole::HoleFeature, st: &mut BuildState) -> Result<(), Cause> {
        let lost = || {
            Cause::told(
                "the sketch that places the holes failed, is suppressed or is missing",
                "Fix or unsuppress that sketch, or edit the hole and place it again.",
            )
        };
        let sf = self.sketch(h.sketch).ok_or_else(lost)?;
        let frame = st.frames.get(&h.sketch).copied().ok_or_else(lost)?;
        let centers = crate::hole::positions(&sf.sketch);
        if centers.is_empty() {
            return Err(Cause::told(
                "the sketch has no points to place holes at",
                "Add sketch points where the holes go, on the face.",
            ));
        }
        let section = h.resolve(&st.variables)?;
        if st.body.is_empty() {
            return Err(Cause::told(
                "there is no body to cut",
                "Move the hole after a feature that makes a body.",
            ));
        }
        let b = st.body.bounds();
        let through = b.diagonal() + (b.center() - frame.origin).length() + 1.0;
        let profile =
            anvil_kernel::Profile::new(anvil_kernel::Loop2::polygon(&section.outline(through), 0), vec![]);
        let profiles = [profile];
        // The section lies in a plane through the axis: x across it, y out of the face.
        let out = if h.reverse { -frame.z } else { frame.z };
        let place = |c: anvil_kernel::Vec2| {
            let x = frame.x;
            Frame { origin: frame.origin + frame.x * c.x + frame.y * c.y, x, y: out, z: x.cross(out) }
        };
        let axis = (anvil_kernel::v2(0.0, 0.0), anvil_kernel::v2(0.0, 1.0));
        let full = std::f64::consts::TAU;

        let mut faceted = Vec::new();
        for &c in &centers {
            faceted.push(revolve(&profiles, &place(c), axis.0, axis.1, full, id)?);
        }
        let mut exact_tools = Vec::new();
        let done = st.exact_step(id, |bodies| {
            let mut out = bodies.to_vec();
            for &c in &centers {
                for t in EXACT.revolve(&profiles, &place(c), axis.0, axis.1, full, id)? {
                    out = EXACT.combine(&out, &t, BodyOp::Cut)?;
                    exact_tools.push(t);
                }
            }
            Ok(out)
        });
        if done {
            st.exact_tools.insert(id, (exact_tools, BodyOp::Cut));
        } else {
            for t in &faceted {
                apply(&mut st.body, t, BodyOp::Cut)?;
            }
        }
        let mut polys = Vec::new();
        for t in faceted {
            polys.extend(t.polygons);
        }
        st.tools.insert(id, (Solid::new(polys), BodyOp::Cut));
        Ok(())
    }
}

/// If the sketch's non-construction geometry has exactly two loose ends and both lie on the
/// axis line (a, b), returns a copy with a closing segment between them.
pub(crate) fn close_along_axis(
    sk: &anvil_sketch::Sketch,
    a: anvil_kernel::Vec2,
    b: anvil_kernel::Vec2,
) -> Option<anvil_sketch::Sketch> {
    let key = |p: anvil_kernel::Vec2| ((p.x * 1e6).round() as i64, (p.y * 1e6).round() as i64);
    let mut uses: HashMap<(i64, i64), (usize, usize)> = HashMap::new();
    for e in sk.entities.iter().filter(|e| !e.construction) {
        let Some(ends) = e.ends() else { continue };
        for p in ends {
            uses.entry(key(sk.pos(p))).or_insert((0, p)).0 += 1;
        }
    }
    let d = b - a;
    let on_axis = |p: anvil_kernel::Vec2| (d.cross(p - a) / d.length().max(1e-12)).abs() < 1e-6;
    let loose: Vec<usize> = uses.values().filter(|(n, _)| *n == 1).map(|&(_, p)| p).collect();
    if loose.len() != 2 || !loose.iter().all(|&p| on_axis(sk.pos(p))) {
        return None;
    }
    let mut s = sk.clone();
    s.add_line(loose[0], loose[1]);
    Some(s)
}
