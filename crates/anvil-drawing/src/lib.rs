//! AnvilCAD drawings: a sheet showing standard views of a part or an assembly, projected
//! from the exact bodies with hidden lines removed or dashed, with model and reference
//! dimensions, a title block filled from the model's properties, and for an assembly a BOM
//! table and balloons, exported as vector PDF or DXF.
//!
//! The behaviour follows the specification in `docs/re/drawings.md`. The pieces:
//!
//! - [`sheet`]: paper sizes, scales and the projection method;
//! - [`document`]: the `.anvdrw` drawing document and its views;
//! - [`hlr`]: hidden-line projection of exact solids;
//! - [`section`]: section views, cut from the part along a line, and hatching;
//! - [`detail`]: detail views, a circle of another view at a larger scale;
//! - [`callout`]: hole callouts from the Hole feature's data;
//! - [`dims`]: model and reference dimensions, and how they are drawn;
//! - [`edit`]: changing a model dimension's value in the part, from the drawing;
//! - [`title`]: the title block and its `{Name}` placeholders;
//! - [`bom`]: an assembly drawing's BOM table and balloons;
//! - [`layout`]: placing the views on the sheet and choosing pens;
//! - [`pdf`] and [`dxf`]: writing the laid-out sheet.

pub mod bom;
pub mod callout;
pub mod detail;
pub mod dims;
pub mod document;
pub mod dxf;
pub mod edit;
pub mod flat_dxf;
pub mod hlr;
pub mod layout;
pub mod pdf;
pub mod section;
pub mod sheet;
pub mod title;

pub use glam;

pub use bom::{AssemblyBom, Balloon, BomTable};
pub use callout::{HoleCallout, HoleData, HoleType};
pub use detail::DetailDef;
pub use dims::{DimSource, Dimension, ModelItem, RefPick};
pub use document::{DRAWING_EXT, DisplayStyle, Drawing, DrawingFileError, TangentEdges, View, ViewRole};
pub use hlr::{LineKind, Orientation, Path2, Progress, ProjectError, ViewGeometry};
pub use layout::{Pen, SheetPicture, layout};
pub use section::{HatchPattern, SectionDef};
pub use sheet::{Projection, Scale, Sheet, SheetSize};
pub use title::{TitleBlock, TitleField};

use anvil_brep::Solid;
use anvil_kernel::Frame;
use anvil_model::assembly::FileStamp;
use anvil_model::{BodyOp, EndCondition, FeatureKind};
use anvil_sketch::Sketch;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Why a part's views cannot be drawn, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartError(pub String);

impl std::fmt::Display for PartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PartError {}

/// A solved sketch of the part and where it lies in model space.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedSketch {
    pub feature: u32,
    pub sketch: Sketch,
    pub frame: Frame,
    /// Dimensions set by an equation: the constraint's index and the equation.
    pub driven: Vec<(usize, String)>,
}

/// The depth of an extrude, from its start plane along its direction.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtrudeDepth {
    pub feature: u32,
    /// The extrude's sketch feature.
    pub sketch: u32,
    /// The start plane: the sketch plane moved along its normal by this much.
    pub start: f64,
    /// +1 when the extrude goes along the sketch normal, -1 against it.
    pub sign: f64,
    pub depth: f64,
    /// The depth is split evenly on both sides of the start plane.
    pub mid_plane: bool,
    /// The expression the depth is set by, if it is not a plain number.
    pub expression: Option<String>,
}

/// A face a fillet, chamfer or revolve made in the finished part, in model space.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureFace {
    /// A point on the cylinder's axis, or on the plane.
    pub origin: glam::DVec3,
    /// The cylinder's axis, or the plane's normal (unit length).
    pub dir: glam::DVec3,
    /// The cylinder's radius; zero for a plane.
    pub radius: f64,
    /// The ends of the face's edges.
    pub corners: Vec<glam::DVec3>,
}

/// A built feature with one size model dimensions show: a fillet's radius, a chamfer's
/// distance or a revolve's angle, and the faces it made, where the dimension is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureSize {
    pub feature: u32,
    pub value: f64,
    /// The expression the value is set by, if it is not a plain number.
    pub expression: Option<String>,
    /// For a fillet its cylinders, for a chamfer its planes, and for a revolve its start
    /// and end faces, in that order.
    pub faces: Vec<FeatureFace>,
    /// For a revolve: a point on its axis and the axis direction, in model space.
    pub axis: Option<(glam::DVec3, glam::DVec3)>,
}

/// Everything a drawing takes from its part or assembly: the exact bodies the views are
/// projected from, the sketches and depths model dimensions come from, the values the
/// title block is filled with, and for an assembly which component each body belongs to
/// and the bill of materials.
#[derive(Debug, Clone, Default)]
pub struct PartData {
    pub bodies: Vec<Solid>,
    /// Every built sketch, in feature order.
    pub sketches: Vec<PlacedSketch>,
    /// Every built Blind or Mid Plane extrude, in feature order.
    pub depths: Vec<ExtrudeDepth>,
    /// Every built circular fillet, in feature order.
    pub fillets: Vec<FeatureSize>,
    /// Every built chamfer, in feature order.
    pub chamfers: Vec<FeatureSize>,
    /// Every built revolve of less than a full turn in one direction or mid plane, in
    /// feature order.
    pub revolves: Vec<FeatureSize>,
    /// Custom properties as they apply in the configuration shown, in the part's order.
    pub properties: Vec<(String, String)>,
    /// The configuration the data comes from.
    pub configuration: String,
    /// Every configuration of the part, in the part's order.
    pub configurations: Vec<String>,
    pub material: Option<String>,
    /// How section views hatch the part's material.
    pub hatch: HatchPattern,
    /// Every built Hole feature, in feature order.
    pub holes: Vec<HoleData>,
    /// The part's file name without its extension.
    pub file_name: String,
    /// For an assembly: the component instance each body belongs to, by its path of
    /// component ids from the top assembly, in `bodies`' order. Empty for a part.
    pub components: Vec<Vec<u32>>,
    /// For an assembly: each body's hatch pattern, after its part's material, in `bodies`'
    /// order. Empty for a part, whose bodies all take `hatch`.
    pub hatches: Vec<HatchPattern>,
    /// For an assembly: its bill of materials. `None` for a part.
    pub bom: Option<AssemblyBom>,
    /// For an assembly: the components left out of the views because their files cannot be
    /// read, as "name: why".
    pub skipped: Vec<String>,
    /// The files the data was read from and how each looked just before it was read, to
    /// tell when one is saved again.
    pub files: Vec<(PathBuf, FileStamp)>,
}

impl PartData {
    pub fn sketch(&self, feature: u32) -> Option<&PlacedSketch> {
        self.sketches.iter().find(|s| s.feature == feature)
    }

    /// True for an assembly's data.
    pub fn is_assembly(&self) -> bool {
        self.bom.is_some()
    }

    /// The hatch pattern of each body, for [`project_views`].
    pub fn hatch_patterns(&self) -> Vec<HatchPattern> {
        if self.hatches.is_empty() { vec![self.hatch] } else { self.hatches.clone() }
    }

    /// True when a file the data was read from has been saved, replaced or removed since.
    pub fn files_changed(&self) -> bool {
        self.files.iter().any(|(f, stamp)| anvil_model::assembly::file_stamp(f) != *stamp)
    }
}

/// The exact bodies a rebuilt part ends with, ready to be projected.
pub fn part_bodies(state: &anvil_model::BuildState) -> Result<Vec<Solid>, PartError> {
    match &state.exact {
        Some(bodies) if !bodies.is_empty() => Ok(bodies.clone()),
        Some(_) => Err(PartError("the part has no solid body yet; add a feature that makes one".into())),
        None => Err(PartError(match &state.faceted_from {
            Some((_, why)) => format!(
                "the part is not exact from one of its features on ({why}), and drawing views need exact geometry"
            ),
            None => "the part is not exact, and drawing views need exact geometry".into(),
        })),
    }
}

/// Rebuilds `doc` in `configuration` (its active one when `None`) and collects what a
/// drawing needs from it.
pub fn part_data(
    doc: &anvil_model::Document,
    configuration: Option<&str>,
    file_name: &str,
) -> Result<PartData, PartError> {
    let mut doc = doc.clone();
    doc.normalize_configurations();
    if let Some(name) = configuration {
        let Some(id) = doc.configuration_by_name(name).map(|c| c.id) else {
            return Err(PartError(format!(
                "the part has no configuration \"{name}\"; choose another configuration for the drawing"
            )));
        };
        doc.activate_configuration(id).map_err(|e| PartError(format!("cannot show \"{name}\": {e}")))?;
    }
    let state = doc.rebuild();
    let bodies = part_bodies(&state)?;
    let mut sketches = Vec::new();
    let mut depths = Vec::new();
    let mut holes = Vec::new();
    let (mut fillets, mut chamfers, mut revolves) = (Vec::new(), Vec::new(), Vec::new());
    let limit = doc.rollback.unwrap_or(usize::MAX).min(doc.features.len());
    for f in doc.features.iter().take(limit) {
        if f.suppressed || state.errors.contains_key(&f.id) {
            continue;
        }
        match &f.kind {
            FeatureKind::Sketch(sf) => {
                if let Some(frame) = state.frames.get(&f.id) {
                    let driven =
                        sf.driven.iter().map(|d| (d.constraint, d.expr.trim().to_string())).collect();
                    sketches.push(PlacedSketch {
                        feature: f.id,
                        sketch: sf.sketch.clone(),
                        frame: *frame,
                        driven,
                    });
                }
            }
            FeatureKind::Extrude(ef) if matches!(ef.end, EndCondition::Blind | EndCondition::MidPlane) => {
                let Ok(depth) = ef.depth.eval(&state.variables) else { continue };
                let start = match &ef.start_offset {
                    Some(d) => match d.eval(&state.variables) {
                        Ok(v) if ef.start_flip => -v,
                        Ok(v) => v,
                        Err(_) => continue,
                    },
                    None => 0.0,
                };
                let boss = ef.op == BodyOp::Boss;
                let sign = if boss != ef.reverse { 1.0 } else { -1.0 };
                depths.push(ExtrudeDepth {
                    feature: f.id,
                    sketch: ef.sketch,
                    start,
                    sign,
                    depth,
                    mid_plane: ef.end == EndCondition::MidPlane,
                    expression: expression(&ef.depth),
                });
            }
            // A variable fillet or chamfer has no one size to dimension.
            FeatureKind::Fillet(ff)
                if ff.profile == anvil_model::FilletProfile::Circular && ff.variable.is_none() =>
            {
                let Ok(radius) = ff.radius.eval(&state.variables) else { continue };
                let faces = owned_faces(&bodies, f.id, |s| match s {
                    anvil_brep::Surface::Cylinder { radius: r, .. } => {
                        (r - radius).abs() <= 1e-6 * radius.max(1.0)
                    }
                    _ => false,
                });
                fillets.push(FeatureSize {
                    feature: f.id,
                    value: radius,
                    expression: expression(&ff.radius),
                    faces,
                    axis: None,
                });
            }
            FeatureKind::Chamfer(cf) if cf.variable.is_none() => {
                let Ok(distance) = cf.distance.eval(&state.variables) else { continue };
                let faces = owned_faces(&bodies, f.id, |s| matches!(s, anvil_brep::Surface::Plane { .. }));
                chamfers.push(FeatureSize {
                    feature: f.id,
                    value: distance,
                    expression: expression(&cf.distance),
                    faces,
                    axis: None,
                });
            }
            FeatureKind::Revolve(rf) if !matches!(rf.kind, anvil_model::RevolveKind::TwoDirection { .. }) => {
                if let Some(r) = revolve_size(f.id, rf, &doc, &state, &bodies) {
                    revolves.push(r);
                }
            }
            FeatureKind::Hole(h) => {
                if let Some(hole) = hole_data(f.id, h, &doc, &state) {
                    holes.push(hole);
                }
            }
            _ => {}
        }
    }
    let active = doc.active_configuration;
    Ok(PartData {
        bodies,
        sketches,
        depths,
        fillets,
        chamfers,
        revolves,
        properties: doc.properties_for(active).into_iter().map(|p| (p.name, p.value)).collect(),
        configuration: doc.active_configuration_name().to_string(),
        configurations: doc.configurations.iter().map(|c| c.name.clone()).collect(),
        material: doc.material.as_ref().map(|m| m.name.clone()),
        hatch: HatchPattern::for_material(
            doc.material.as_ref().map(|m| m.name.as_str()),
            doc.material.as_ref().is_some_and(|m| m.class == anvil_model::material::MaterialClass::Plastic),
        ),
        holes,
        file_name: file_name.to_string(),
        ..PartData::default()
    })
}

/// The expression a dimension is set by, if it is not a plain number.
fn expression(d: &anvil_model::Dim) -> Option<String> {
    match d {
        anvil_model::Dim::Value(_) => None,
        anvil_model::Dim::Expr(e) => Some(e.trim().to_string()),
    }
}

/// The faces of `bodies` that feature `owner` made and whose surface passes `keep`, in the
/// bodies' order.
fn owned_faces(
    bodies: &[Solid],
    owner: u32,
    keep: impl Fn(&anvil_brep::Surface) -> bool,
) -> Vec<FeatureFace> {
    let mut out = Vec::new();
    for b in bodies {
        for face in b.faces.iter().filter(|f| f.owner == owner && keep(&f.surface)) {
            if let Some(ff) = feature_face(b, face) {
                out.push(ff);
            }
        }
    }
    out
}

fn feature_face(b: &Solid, face: &anvil_brep::topo::Face) -> Option<FeatureFace> {
    let (frame, radius) = match face.surface {
        anvil_brep::Surface::Plane { frame } => (frame, 0.0),
        anvil_brep::Surface::Cylinder { frame, radius } => (frame, radius),
        _ => return None,
    };
    let mut corners = Vec::new();
    for l in face.loops() {
        for c in &l.coedges {
            if let Some(p) = b.coedge_vertices(*c).and_then(|(v, _)| b.vertex(v)) {
                corners.push(p.point);
            }
        }
    }
    let dir = frame.z.normalize_or_zero();
    (!corners.is_empty() && dir != glam::DVec3::ZERO).then_some(FeatureFace {
        origin: frame.origin,
        dir,
        radius,
        corners,
    })
}

/// A revolve's angle, axis, and start and end faces, when it turns less than a full turn.
fn revolve_size(
    feature: u32,
    rf: &anvil_model::RevolveFeature,
    doc: &anvil_model::Document,
    state: &anvil_model::BuildState,
    bodies: &[Solid],
) -> Option<FeatureSize> {
    use anvil_brep::FaceTag;
    let angle = rf.angle.eval(&state.variables).ok()?;
    if angle >= 360.0 - 1e-9 {
        return None;
    }
    let frame = state.frames.get(&rf.sketch)?;
    let sk = doc.sketch(rf.sketch)?;
    let (a, b) = match sk.sketch.entities.get(rf.axis).map(|e| e.geom.clone()) {
        Some(anvil_sketch::Geom::Line { a, b }) => (sk.sketch.pos(a), sk.sketch.pos(b)),
        _ => return None,
    };
    let d3 = |v: anvil_kernel::Vec3| glam::DVec3::new(v.x, v.y, v.z);
    let (pa, pb) = (d3(frame.to_world(a)), d3(frame.to_world(b)));
    let dir = (pb - pa).normalize_or_zero();
    if dir == glam::DVec3::ZERO {
        return None;
    }
    let cap = |tag: FaceTag| {
        bodies.iter().find_map(|body| {
            body.faces.iter().find(|f| f.owner == feature && f.tag == tag).and_then(|f| feature_face(body, f))
        })
    };
    let faces = vec![cap(FaceTag::StartCap)?, cap(FaceTag::EndCap)?];
    Some(FeatureSize {
        feature,
        value: angle,
        expression: expression(&rf.angle),
        faces,
        axis: Some((pa, dir)),
    })
}

/// What a drawing needs from a built Hole feature: its resolved sizes, where its holes
/// are, and which way they run.
fn hole_data(
    feature: u32,
    h: &anvil_model::HoleFeature,
    doc: &anvil_model::Document,
    state: &anvil_model::BuildState,
) -> Option<HoleData> {
    use anvil_model::HoleKind;
    let vars = &state.variables;
    let sec = h.resolve(vars).ok()?;
    let frame = state.frames.get(&h.sketch)?;
    let sk = doc.features.iter().find(|f| f.id == h.sketch).and_then(|f| match &f.kind {
        FeatureKind::Sketch(sf) => Some(&sf.sketch),
        _ => None,
    })?;
    let d3 = |v: anvil_kernel::Vec3| glam::DVec3::new(v.x, v.y, v.z);
    let out = if h.reverse { -frame.z } else { frame.z };
    let centres: Vec<glam::DVec3> = anvil_model::hole::positions(sk)
        .into_iter()
        .map(|c| d3(frame.origin + frame.x * c.x + frame.y * c.y))
        .collect();
    if centres.is_empty() {
        return None;
    }
    let kind = match &h.kind {
        HoleKind::Simple => HoleType::Simple,
        HoleKind::Counterbore { .. } => {
            let (diameter, depth) = sec.counterbore?;
            HoleType::Counterbore { diameter, depth }
        }
        HoleKind::Countersink(_) => {
            let (diameter, angle) = sec.sink?;
            HoleType::Countersink { diameter, angle }
        }
        HoleKind::Tapped { major, pitch, thread_depth } => {
            let (m, p, t) = (major.eval(vars).ok()?, pitch.eval(vars).ok()?, thread_depth.eval(vars).ok()?);
            HoleType::Tapped { thread: callout::thread_name(h.size.as_ref(), m, p), depth: t }
        }
    };
    let near_sink = match h.kind {
        HoleKind::Countersink(_) => None,
        _ => sec.sink,
    };
    let outer = [Some(sec.diameter), sec.counterbore.map(|c| c.0), sec.sink.map(|s| s.0)]
        .into_iter()
        .flatten()
        .fold(0.0, f64::max);
    Some(HoleData {
        feature,
        kind,
        diameter: sec.diameter,
        depth: sec.depth,
        near_sink,
        centres,
        axis: -d3(out),
        outer_radius: 0.5 * outer,
    })
}

/// Loads and rebuilds the part file at `path` in `configuration` (its saved active one
/// when `None`) and collects what a drawing needs from it.
pub fn load_part(path: &Path, configuration: Option<&str>) -> Result<PartData, PartError> {
    // Taken before reading, so a save during the read is seen as a change later.
    let stamp = anvil_model::assembly::file_stamp(path);
    let doc = anvil_model::Document::load(path)
        .map_err(|e| PartError(format!("cannot open the part {}: {e}", path.display())))?;
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut data = part_data(&doc, configuration, &name)?;
    data.files = vec![(path.to_path_buf(), stamp)];
    Ok(data)
}

/// Loads what a drawing needs from the part or assembly file at `path`; `configuration`
/// applies to parts only.
pub fn load_model(path: &Path, configuration: Option<&str>) -> Result<PartData, PartError> {
    if anvil_model::assembly::is_assembly_path(&path.to_string_lossy()) {
        load_assembly(path)
    } else {
        load_part(path, configuration)
    }
}

/// Loads the assembly file at `path`, solves it, and collects what a drawing needs from it
/// and every file it uses.
pub fn load_assembly(path: &Path) -> Result<PartData, PartError> {
    let stamp = anvil_model::assembly::file_stamp(path);
    let asm = anvil_model::assembly::Assembly::load(path)
        .map_err(|e| PartError(format!("cannot open the assembly {}: {e}", path.display())))?;
    let mut parts = anvil_model::assembly::Parts::for_file(path);
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut data = assembly_data(&asm, &mut parts, &name)?;
    data.files = parts.stamps();
    data.files.insert(0, (path.to_path_buf(), stamp));
    Ok(data)
}

/// What a drawing needs from an assembly, its files read through `parts`: the exact
/// bodies of every visible part at every depth, placed where the solved assembly puts
/// them, which component each belongs to, and the bill of materials.
pub fn assembly_data(
    asm: &anvil_model::assembly::Assembly,
    parts: &mut anvil_model::assembly::Parts,
    file_name: &str,
) -> Result<PartData, PartError> {
    let mut asm = asm.clone();
    asm.solve(parts);
    let (placed, errors) = asm.placed_parts(parts);
    let mut data = PartData {
        file_name: file_name.to_string(),
        properties: asm.custom_properties.iter().map(|p| (p.name.clone(), p.value.clone())).collect(),
        skipped: errors.iter().map(|e| format!("{}: {}", e.name, e.error)).collect(),
        ..PartData::default()
    };
    let mut names: HashMap<Vec<u32>, String> = HashMap::new();
    for p in &placed {
        names.insert(p.path.clone(), p.name.clone());
        if p.hidden {
            continue;
        }
        let Ok(part) = parts.get(&p.file, p.configuration.as_deref()) else { continue };
        let exact = match &part.state.exact {
            Some(b) if b.is_empty() => continue,
            Some(b) => b,
            None => {
                let why = part_bodies(&part.state).err().map(|e| e.0).unwrap_or_default();
                return Err(PartError(format!("{}: {why}", p.name)));
            }
        };
        let material = part.doc.material.as_ref();
        let hatch = HatchPattern::for_material(
            material.map(|m| m.name.as_str()),
            material.is_some_and(|m| m.class == anvil_model::material::MaterialClass::Plastic),
        );
        let f = anvil_model::exact::frame(&p.placement);
        for b in exact {
            data.bodies.push(b.transformed(&f));
            data.components.push(p.path.clone());
            data.hatches.push(hatch);
        }
    }
    let bom = AssemblyBom {
        top: asm.bom(parts, anvil_model::assembly::BomView::TopLevel),
        parts: asm.bom(parts, anvil_model::assembly::BomView::PartsOnly),
        indented: asm.bom(parts, anvil_model::assembly::BomView::Indented),
        names: HashMap::new(),
    };
    for r in bom.top.iter().chain(&bom.indented) {
        for i in &r.instances {
            if names.contains_key(i) {
                continue;
            }
            if let Some(n) = asm.path_name(parts, i) {
                names.insert(i.clone(), n);
            }
        }
    }
    data.bom = Some(AssemblyBom { names, ..bom });
    Ok(data)
}

/// The views of a drawing, projected: each view's lines by id, and why any view could not
/// be made, in words for the user.
#[derive(Debug, Clone, Default)]
pub struct Projected {
    pub geometry: HashMap<u32, ViewGeometry>,
    pub failed: HashMap<u32, String>,
}

/// Projects every view of `drawing` from `bodies`: standard views once per direction,
/// section views cut from the bodies (each hatched with its pattern in `hatch`, the last
/// for bodies past its end), and detail views clipped from their parents.
pub fn project_views(
    drawing: &Drawing,
    bodies: &[Solid],
    hatch: &[HatchPattern],
    progress: &Progress,
) -> Result<Projected, ProjectError> {
    let projection = drawing.sheet.projection;
    let mut dirs: Vec<Orientation> = Vec::new();
    let mut sections = 0;
    for v in &drawing.views {
        match v.role {
            ViewRole::Section => sections += 1,
            ViewRole::Detail => {}
            r => {
                let o = r.orientation(projection);
                if !dirs.contains(&o) {
                    dirs.push(o);
                }
            }
        }
    }
    progress.set_stages(dirs.len() + sections);
    let mut stage = 0;
    let mut by_dir: HashMap<Orientation, ViewGeometry> = HashMap::new();
    let mut out = Projected::default();
    for v in &drawing.views {
        match v.role {
            ViewRole::Section | ViewRole::Detail => {}
            r => {
                let o = r.orientation(projection);
                if let std::collections::hash_map::Entry::Vacant(e) = by_dir.entry(o) {
                    progress.begin_stage(stage);
                    stage += 1;
                    e.insert(hlr::project(bodies, &o.axes(), progress)?);
                }
                if let Some(g) = by_dir.get(&o) {
                    out.geometry.insert(v.id, g.clone());
                }
            }
        }
    }
    for v in drawing.views.iter().filter(|v| v.role == ViewRole::Section) {
        progress.begin_stage(stage);
        stage += 1;
        let Some(def) = &v.section else {
            out.failed
                .insert(v.id, "the section view has no cutting line; delete it and make it again".into());
            continue;
        };
        match section::project_section(def, bodies, hatch, progress)? {
            Ok(g) => {
                out.geometry.insert(v.id, g);
            }
            Err(e) => {
                out.failed.insert(v.id, e.0);
            }
        }
    }
    // Details of details need their parent first; each pass places those whose parent is in.
    let mut left: Vec<&View> = drawing.views.iter().filter(|v| v.role == ViewRole::Detail).collect();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|v| {
            let Some(def) = &v.detail else {
                out.failed.insert(v.id, "the detail view has no circle; delete it and make it again".into());
                return false;
            };
            if let Some(why) = out.failed.get(&def.parent).cloned() {
                out.failed.insert(v.id, format!("its parent view cannot be shown: {why}"));
                return false;
            }
            let (Some(parent), Some(o)) =
                (out.geometry.get(&def.parent), drawing.view_orientation(def.parent))
            else {
                return true;
            };
            let (c, r) = def.circle(&o.axes());
            let g = detail::detail_geometry(parent, c, r);
            out.geometry.insert(v.id, g);
            false
        });
        if left.len() == before {
            for v in left {
                out.failed.insert(v.id, "its parent view is missing; delete it".into());
            }
            break;
        }
    }
    Ok(out)
}

/// Writes `bytes` to `path` through a temporary file, so a crash never leaves half a file.
fn write_atomic(path: &Path, ext: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{ext}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Writes the drawing's sheet to a PDF file.
pub fn export_pdf(
    drawing: &Drawing,
    geometry: &HashMap<u32, ViewGeometry>,
    part: Option<&PartData>,
    path: &Path,
    title: &str,
) -> std::io::Result<()> {
    let pic = layout::layout_full(drawing, geometry, part, title);
    write_atomic(path, "pdf", &pdf::write_pdf(&pic.for_output(), title))
}

/// Writes the drawing's sheet to a DXF file.
pub fn export_dxf(
    drawing: &Drawing,
    geometry: &HashMap<u32, ViewGeometry>,
    part: Option<&PartData>,
    path: &Path,
    title: &str,
) -> std::io::Result<()> {
    let pic = layout::layout_full(drawing, geometry, part, title);
    write_atomic(path, "dxf", dxf::write_dxf(&pic.for_output()).as_bytes())
}

#[cfg(test)]
mod tests;
