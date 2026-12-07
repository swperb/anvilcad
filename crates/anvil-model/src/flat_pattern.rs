//! The sheet-metal flat pattern: the part unrolled flat, with its bend lines, its bend
//! table, and the developed length of every bend from the part's K-factor.
//!
//! Specified in `docs/re/sheet-metal.md`, "Flat pattern". While the part is rebuilt, each
//! Base Flange, Flange and Hem records how it lies flat ([`FlatModel`]): the flat pieces it
//! adds, each a prism of the sheet's thickness in one flat coordinate system, and for each
//! flat wall the rigid motion that folds it into place. A bend takes BA = A (R + K T) of
//! flat sheet. [`Document::flat_pattern`] then reads the finished part against that
//! record: when only sheet-metal features shaped it, the record is the flat pattern; when
//! later cuts or holes went through its walls, each wall is cut out of the part, moved
//! flat and checked to be cut square through.
//!
//! Flat coordinates: the sheet lies in `-T <= z <= 0`, and its top face, `z = 0`, is the
//! fixed side, which faces the first base flange's sketch normal.

use crate::document::Document;
use crate::exact;
use crate::failure::Cause;
use crate::rebuild::{BuildState, ExactBody};
use crate::sheet_metal::{bend_section, EdgeSite, Sheet};
use anvil_brep as brep;
use anvil_brep::boolean::{boolean, BoolOp};
use anvil_kernel::offset::travel;
use anvil_kernel::{v2, Frame, Loop2, Profile, Seg2, Vec2, Vec3};
use glam::{DVec2, DVec3};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// How far apart two lengths may be and still be the same, mm.
const TOL: f64 = 1e-7;

/// A rigid motion as a frame: `p` goes to `origin + x p.x + y p.y + z p.z`.
type Motion = brep::Frame;

fn compose(a: &Motion, b: &Motion) -> Motion {
    b.moved(a)
}

fn inverse(m: &Motion) -> Motion {
    let col = |i: usize| DVec3::new(m.x[i], m.y[i], m.z[i]);
    Motion {
        origin: DVec3::new(-m.origin.dot(m.x), -m.origin.dot(m.y), -m.origin.dot(m.z)),
        x: col(0),
        y: col(1),
        z: col(2),
    }
}

fn d3(v: Vec3) -> DVec3 {
    DVec3::new(v.x, v.y, v.z)
}

fn k3(d: DVec3) -> Vec3 {
    Vec3 { x: d.x, y: d.y, z: d.z }
}

/// The kernel frame for a motion, to extrude in.
fn kframe(m: &Motion) -> Frame {
    Frame { origin: k3(m.origin), x: k3(m.x), y: k3(m.y), z: k3(m.z) }
}

/// The rectangle `u0..u1` x `v0..v1` in `frame`'s xy plane, extruded from `w0` to `w1`.
fn slab(
    frame: &Motion,
    (u0, u1): (f64, f64),
    (v0, v1): (f64, f64),
    (w0, w1): (f64, f64),
) -> Result<Vec<ExactBody>, Cause> {
    let rect = Profile::new(Loop2::rectangle(v2(u0, v0), v2(u1, v1), 0), vec![]);
    Ok(exact::extrude(&[rect], &kframe(frame), w0, w1, 0)?)
}

fn volume(bodies: &[ExactBody]) -> Result<f64, Cause> {
    let mut v = 0.0;
    for b in bodies {
        v += brep::mass::exact_properties(b).map_err(|e| Cause::from(e.to_string()))?.volume;
    }
    Ok(v)
}

fn subtract(bodies: &[ExactBody], tools: &[ExactBody]) -> Result<Vec<ExactBody>, Cause> {
    let mut out = bodies.to_vec();
    for t in tools {
        let mut next = Vec::new();
        for b in &out {
            next.extend(boolean(b, t, BoolOp::Subtract).map_err(|e| Cause::from(e.to_string()))?);
        }
        out = next;
    }
    Ok(out)
}

fn intersect(bodies: &[ExactBody], tools: &[ExactBody]) -> Result<Vec<ExactBody>, Cause> {
    let mut out = Vec::new();
    for b in bodies {
        for t in tools {
            out.extend(boolean(b, t, BoolOp::Intersect).map_err(|e| Cause::from(e.to_string()))?);
        }
    }
    Ok(out)
}

fn moved(bodies: &[ExactBody], m: &Motion) -> Vec<ExactBody> {
    bodies.iter().map(|b| b.transformed(m)).collect()
}

/// A flat wall of the sheet.
#[derive(Clone, Debug)]
struct Wall {
    feature: u32,
    /// Flat coordinates to where the wall is on the part.
    to_world: Motion,
    /// The wall flat.
    flat: Vec<ExactBody>,
    /// The wall where it is on the part.
    fold: Vec<ExactBody>,
    /// Whether `fold` is `flat` moved by `to_world`. A teardrop's run is not: its end is
    /// cut where it rests on the sheet, and its flat length is the neutral sheet's.
    rigid: bool,
}

/// A bend.
#[derive(Clone, Debug)]
struct Bend {
    feature: u32,
    /// The bend region flat; empty when it takes no length (a closed hem with K = 0).
    flat: Vec<ExactBody>,
    /// The bend where it is on the part.
    fold: Vec<ExactBody>,
    line: [DVec2; 2],
    up: bool,
    angle: f64,
    radius: f64,
    allowance: f64,
}

/// How a flange or hem continues past its bend.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Run {
    /// A straight wall this long, square-ended.
    Straight(f64),
    /// A teardrop's run down to the sheet, landing at `qi` (inside face) and `qo`
    /// (outside face), in the edge's frame.
    Teardrop { qi: Vec2, qo: Vec2 },
}

/// What a Base Flange was made from.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Base<'a> {
    /// Closed outlines: a plate.
    Plate(&'a [Profile]),
    /// Open chains of lines and arcs: a bent profile.
    Open(&'a [Vec<Seg2>]),
}

/// Lines on one infinite line: its direction, its offset, and each line's span along it
/// with +1 or -1 for the way it runs.
type Carrier = (DVec2, f64, Vec<(f64, f64, i32)>);

/// How the sheet lies flat, recorded feature by feature as the part is rebuilt.
#[derive(Clone, Debug, Default)]
pub struct FlatModel {
    sheet: Option<Sheet>,
    walls: Vec<Wall>,
    bends: Vec<Bend>,
    /// The sheet-metal features recorded, in tree order.
    features: BTreeSet<u32>,
    /// The first feature the record could not follow, and why.
    problem: Option<(u32, Cause)>,
}

impl FlatModel {
    fn fail(&mut self, id: u32, why: Cause) {
        if self.problem.is_none() {
            self.problem = Some((id, why));
        }
    }

    /// Records a Base Flange: a plate from closed outlines, or open chains thickened to
    /// the left (`flip`: right) and extruded `z0..z1`.
    pub(crate) fn base_flange(
        &mut self,
        id: u32,
        sheet: Sheet,
        frame: &Frame,
        base: Base,
        flip: bool,
        (z0, z1): (f64, f64),
    ) {
        self.features.insert(id);
        if self.sheet.is_some() {
            return self.fail(
                id,
                Cause::told(
                    "the part has more than one base flange, and a flat pattern is made from one sheet",
                    "Make the part from one Base Flange, with Flanges and Hems on its edges.",
                ),
            );
        }
        self.sheet = Some(sheet);
        let r = match base {
            Base::Plate(profiles) => self.plate(id, sheet, frame, profiles, flip),
            Base::Open(chains) => match chains {
                [one] => self.open(id, sheet, frame, one, flip, (z0, z1)),
                _ => Err(Cause::told(
                    "its sketch has several open profiles, which make separate sheets",
                    "Draw the bent profile as one chain of lines and arcs.",
                )),
            },
        };
        if let Err(e) = r {
            self.fail(id, e);
        }
    }

    fn plate(
        &mut self,
        id: u32,
        sheet: Sheet,
        frame: &Frame,
        profiles: &[Profile],
        flip: bool,
    ) -> Result<(), Cause> {
        let t = sheet.thickness;
        if profiles.len() != 1 {
            return Err(Cause::told(
                "its sketch has several separate outlines, which make separate sheets",
                "Draw the plate as one outline, with any holes inside it.",
            ));
        }
        let f = exact::frame(frame);
        // The top of the plate is on the sketch normal's side.
        let to_world = if flip { f } else { f.offset(t) };
        let flat = exact::extrude(profiles, &Frame::WORLD, -t, 0.0, 0)?;
        let fold = moved(&flat, &to_world);
        self.walls.push(Wall { feature: id, to_world, flat, fold, rigid: true });
        Ok(())
    }

    /// An open base flange: walls along its lines and bends at its arcs, laid flat along
    /// x from the chain's first end, its depth along y.
    fn open(
        &mut self,
        id: u32,
        sheet: Sheet,
        frame: &Frame,
        chain: &[Seg2],
        flip: bool,
        (z0, z1): (f64, f64),
    ) -> Result<(), Cause> {
        let (t, k) = (sheet.thickness, sheet.k_factor);
        let r = sheet.bend_radius;
        let (left, right) = if flip { (0.0, t) } else { (t, 0.0) };
        let segs = crate::thin::round_corners(chain, |turns_left| r + if turns_left { left } else { right })?;
        let f = exact::frame(frame);
        let p3 = |p: Vec2| d3(frame.to_world(p));
        let dir3 = |d: Vec2| f.x * d.x + f.y * d.y;
        let (y0, y1) = if flip { (-z1, -z0) } else { (z0, z1) };
        // The wall's flat-to-part motion for a line from `a` along unit `d`, at flat x0.
        let wall_motion = |a: Vec2, d: Vec2, x0: f64| {
            let n = v2(-d.y, d.x);
            let (y, z) = if flip { (-f.z, dir3(n)) } else { (f.z, -dir3(n)) };
            Motion { origin: p3(a) - dir3(d) * x0, x: dir3(d), y, z }
        };
        let mut x = 0.0;
        let mut last_dir: Option<Vec2> = None;
        for seg in &segs {
            let start_dir = travel(seg, false);
            if let Some(prev) = last_dir {
                if prev.cross(start_dir).abs() > 1e-6 || prev.dot(start_dir) < 0.0 {
                    return Err(Cause::told(
                        "an arc in its profile meets the next curve at a corner rather than smoothly",
                        "Make each arc in the bent profile tangent to the curves on either side.",
                    ));
                }
            }
            last_dir = Some(travel(seg, true));
            match *seg {
                Seg2::Line { a, b, .. } => {
                    let len = a.distance(b);
                    let to_world = wall_motion(a, (b - a).normalized(), x);
                    let flat = slab(&Motion::world(), (x, x + len), (y0, y1), (-t, 0.0))?;
                    // The flat slab is in x/y with z the thickness: extrude along z.
                    let fold = moved(&flat, &to_world);
                    self.walls.push(Wall { feature: id, to_world, flat, fold, rigid: true });
                    x += len;
                }
                Seg2::Arc { center, radius, start, sweep, .. } => {
                    let toward_centre_is_sheet = (sweep > 0.0) != flip;
                    let inside = if toward_centre_is_sheet { radius - t } else { radius };
                    let angle = sweep.abs();
                    let allowance = angle * (inside + k * t);
                    let s0 = center + Vec2::from_angle(start) * radius;
                    let up = {
                        let m = wall_motion(s0, start_dir, x);
                        (p3(center) - p3(s0)).dot(m.z) > 0.0
                    };
                    let flat = if allowance > TOL {
                        slab(&Motion::world(), (x, x + allowance), (y0, y1), (-t, 0.0))?
                    } else {
                        Vec::new()
                    };
                    let sector = annulus(center, inside, inside + t, start, sweep);
                    let fold = exact::extrude(&[sector], frame, z0, z1, 0)?;
                    let xm = x + 0.5 * allowance;
                    self.bends.push(Bend {
                        feature: id,
                        flat,
                        fold,
                        line: [DVec2::new(xm, y0), DVec2::new(xm, y1)],
                        up,
                        angle,
                        radius: inside,
                        allowance,
                    });
                    x += allowance;
                }
                _ => {
                    return Err(Cause::told(
                        "its profile has a curve that is not a line or an arc",
                        "Draw the bent profile with lines and arcs only.",
                    ))
                }
            }
        }
        Ok(())
    }

    /// Records a Flange or Hem on the edge at `site`: its bend starts at `u0`, has inside
    /// radius `r` and turns through `angle`, then continues as `run`.
    pub(crate) fn attach(&mut self, id: u32, site: &EdgeSite, u0: f64, r: f64, angle: f64, run: Run) {
        self.features.insert(id);
        if self.problem.is_some() {
            return;
        }
        if let Err(e) = self.try_attach(site, id, u0, r, angle, run) {
            self.fail(id, e);
        }
    }

    fn try_attach(
        &mut self,
        site: &EdgeSite,
        id: u32,
        u0: f64,
        r: f64,
        angle: f64,
        run: Run,
    ) -> Result<(), Cause> {
        let Some(sheet) = self.sheet else {
            return Err(Cause::told(
                "there is no base flange before it",
                "Start the part with a Base Flange.",
            ));
        };
        let (t, k) = (sheet.thickness, sheet.k_factor);
        let (w0, w1) = (site.w0, site.w1);
        let world = exact::frame(&site.frame);
        // The wall the edge is on: the sheet just inside the edge.
        let probe = world.apply_point(DVec3::new(-0.05 * t, -0.5 * t, 0.5 * (w0 + w1)));
        let parent = self
            .walls
            .iter()
            .position(|w| w.fold.iter().any(|b| brep::boolean::contains_point(b, probe).unwrap_or(false)))
            .ok_or_else(|| {
                Cause::told(
                    "its edge is not on a flat wall of the sheet the flat pattern knows",
                    "Put flanges and hems on edges of the base flange or of other flanges.",
                )
            })?;
        if !self.walls[parent].rigid {
            return Err(Cause::told(
                "its edge is on a teardrop hem's run",
                "Put flanges and hems on flat walls of the sheet.",
            ));
        }
        let site_flat = compose(&inverse(&self.walls[parent].to_world), &world);
        if (site_flat.y.z.abs() - 1.0).abs() > 1e-6 {
            return Err(Cause::told(
                "its edge is not square to the sheet as the flat pattern has it",
                "Put flanges and hems on edges along the end of the sheet.",
            ));
        }
        if u0 < 0.0 {
            let cut = slab(&site_flat, (u0, 0.0), (-t, 0.0), (w0, w1))?;
            let w = &mut self.walls[parent];
            w.flat = subtract(&w.flat, &cut)?;
            w.fold = moved(&w.flat, &w.to_world);
        }
        let allowance = angle * (r + k * t);
        let fold = exact::extrude(&[bend_section(u0, r, t, angle, 0.0)], &site.frame, w0, w1, 0)?;
        let flat = if allowance > TOL {
            slab(&site_flat, (u0, u0 + allowance), (-t, 0.0), (w0, w1))?
        } else {
            Vec::new()
        };
        let um = u0 + 0.5 * allowance;
        let line = [w0, w1].map(|w| {
            let p = site_flat.apply_point(DVec3::new(um, 0.0, w));
            DVec2::new(p.x, p.y)
        });
        self.bends.push(Bend {
            feature: id,
            flat,
            fold,
            line,
            up: site_flat.y.z > 0.0,
            angle,
            radius: r,
            allowance,
        });
        // Past the bend, in the edge's frame: the inside face leaves the bend at i1 along
        // `dir`, with the inside face's normal `n` (the edge frame's +v carried round).
        let (sin, cos) = angle.sin_cos();
        let i1 = v2(u0 + r * sin, r - r * cos);
        let o1 = v2(u0 + (r + t) * sin, r - (r + t) * cos);
        let ue = u0 + allowance;
        let turn = Motion {
            origin: DVec3::new(i1.x - ue * cos, i1.y - ue * sin, 0.0),
            x: DVec3::new(cos, sin, 0.0),
            y: DVec3::new(-sin, cos, 0.0),
            z: DVec3::Z,
        };
        let to_world = compose(&world, &compose(&turn, &inverse(&site_flat)));
        match run {
            Run::Straight(len) if len > TOL => {
                let flat = slab(&site_flat, (ue, ue + len), (-t, 0.0), (w0, w1))?;
                let fold = moved(&flat, &to_world);
                self.walls.push(Wall { feature: id, to_world, flat, fold, rigid: true });
            }
            Run::Straight(_) => {}
            Run::Teardrop { qi, qo } => {
                // Flat, the run is as long as the neutral sheet, from the bend to where
                // it meets the face it rests on.
                let len = (1.0 - k) * i1.distance(qi) + k * o1.distance(qo);
                let flat = slab(&site_flat, (ue, ue + len), (-t, 0.0), (w0, w1))?;
                let quad = Profile::new(Loop2::polygon(&[i1, qi, qo, o1], 0), vec![]);
                let fold = exact::extrude(&[quad], &site.frame, w0, w1, 0)?;
                self.walls.push(Wall { feature: id, to_world, flat, fold, rigid: false });
            }
        }
        Ok(())
    }
}

/// The ring sector between radii `r0` and `r1` about `c`, from angle `start` through
/// `sweep`.
fn annulus(c: Vec2, r0: f64, r1: f64, start: f64, sweep: f64) -> Profile {
    let at = |r: f64, a: f64| c + Vec2::from_angle(a) * r;
    let end = start + sweep;
    let mut segs = vec![Seg2::Arc { center: c, radius: r1, start, sweep, source: 0 }];
    segs.push(Seg2::Line { a: at(r1, end), b: at(r0, end), source: 1 });
    if r0 > 0.0 {
        segs.push(Seg2::Arc { center: c, radius: r0, start: end, sweep: -sweep, source: 2 });
        segs.push(Seg2::Line { a: at(r0, start), b: at(r1, start), source: 3 });
    } else {
        segs.push(Seg2::Line { a: c, b: at(r1, start), source: 3 });
    }
    Profile::new(Loop2::new(segs), vec![])
}

/// A curve of the flat pattern's outline, in flat coordinates (mm).
#[derive(Clone, Debug, PartialEq)]
pub enum FlatCurve {
    Line {
        a: DVec2,
        b: DVec2,
    },
    /// Counter-clockwise from `start` through `sweep` radians.
    Arc {
        center: DVec2,
        radius: f64,
        start: f64,
        sweep: f64,
    },
    Circle {
        center: DVec2,
        radius: f64,
    },
    /// Ellipses and splines, traced within 0.01 mm.
    Polyline(Vec<DVec2>),
}

/// A bend line of the flat pattern, and what the bend does.
#[derive(Clone, Debug, PartialEq)]
pub struct BendLine {
    /// B1, B2, ... in tree order.
    pub tag: String,
    pub a: DVec2,
    pub b: DVec2,
    /// The sheet past the line lifts towards a viewer on the fixed side.
    pub up: bool,
    /// Degrees.
    pub angle: f64,
    /// Inside radius, mm.
    pub radius: f64,
    /// Flat length the bend takes, mm.
    pub allowance: f64,
    /// The feature the bend belongs to, by name.
    pub feature: String,
}

/// The part laid flat.
#[derive(Clone, Debug)]
pub struct FlatPattern {
    pub thickness: f64,
    pub k_factor: f64,
    /// The flat sheet, in flat coordinates: `-T <= z <= 0`, the fixed side on top. One
    /// piece per wall and bend region.
    pub pieces: Vec<ExactBody>,
    /// Flat coordinates to where the fixed side lies on the part, to show the flat
    /// pattern in place.
    pub to_world: brep::Frame,
    pub outline: Vec<FlatCurve>,
    pub bends: Vec<BendLine>,
    /// Area of the sheet, mm^2.
    pub area: f64,
    /// Corners of the outline's bounding box.
    pub min: DVec2,
    pub max: DVec2,
}

impl FlatPattern {
    /// The bend table as CSV: one row per bend, in tree order.
    pub fn bend_table_csv(&self) -> String {
        let mut s = String::from(
            "Tag,Direction,Angle (deg),Inside radius (mm),K-factor,Bend allowance (mm),Feature\r\n",
        );
        for b in &self.bends {
            // A name a spreadsheet would read as a formula is kept as text.
            let name = if b.feature.starts_with(['=', '+', '-', '@', '\t', '\r']) {
                format!("'{}", b.feature)
            } else {
                b.feature.clone()
            };
            let feature = if name.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", name.replace('"', "\"\""))
            } else {
                name
            };
            let _ = write!(
                s,
                "{},{},{},{},{},{},{}\r\n",
                b.tag,
                if b.up { "UP" } else { "DOWN" },
                fmt(b.angle),
                fmt(b.radius),
                fmt(self.k_factor),
                fmt(b.allowance),
                feature
            );
        }
        s
    }
}

/// A number to four decimals, trailing zeros dropped.
fn fmt(v: f64) -> String {
    let v = if v.abs() < 5e-5 { 0.0 } else { v };
    let mut s = format!("{v:.4}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

impl Document {
    fn feature_name(&self, id: u32) -> String {
        self.feature(id).map(|f| f.name.clone()).unwrap_or_else(|| format!("feature {id}"))
    }

    /// The part's flat pattern, or why there is none.
    pub fn flat_pattern(&self, st: &BuildState) -> Result<FlatPattern, Cause> {
        let m = &st.flat;
        if let Some((id, why)) = &m.problem {
            return Err(prefixed(&self.feature_name(*id), why));
        }
        let (Some(sheet), Some(fixed)) = (m.sheet, m.walls.first()) else {
            return Err(Cause::told(
                "the part has no sheet metal to lay flat",
                "Start the part with a Base Flange; its flat pattern then shows here.",
            ));
        };
        let bodies = st.exact.as_ref().ok_or_else(|| {
            Cause::told(
                "the part left the exact kernel, so it cannot be unrolled",
                "Fix or suppress the feature that moved it off the exact kernel.",
            )
        })?;
        let t = sheet.thickness;
        let part = volume(bodies)?;
        let mut foreign: Vec<u32> = bodies
            .iter()
            .flat_map(|b| b.faces.iter().map(|f| f.owner))
            .filter(|o| !m.features.contains(o))
            .collect::<BTreeSet<u32>>()
            .into_iter()
            .collect();
        foreign.retain(|id| self.feature(*id).is_some());
        let names = foreign.iter().map(|id| self.feature_name(*id)).collect::<Vec<_>>().join(", ");
        let mut pieces: Vec<ExactBody> = Vec::new();
        let mut accounted = 0.0;
        for w in &m.walls {
            if foreign.is_empty() || !w.rigid {
                if !foreign.is_empty() {
                    intact(bodies, &w.fold, &names, &self.feature_name(w.feature), "run")?;
                }
                accounted += volume(&w.fold)?;
                pieces.extend(w.flat.iter().cloned());
                continue;
            }
            let cut = intersect(bodies, &w.fold).map_err(|e| couldnt(&names, e))?;
            let flat = moved(&cut, &inverse(&w.to_world));
            for p in &flat {
                if !square_through(p, t) {
                    return Err(Cause::told(
                        format!("{names} does not pass square through the sheet, so the flat pattern cannot show it"),
                        "Cut holes and cuts straight through the sheet, square to its face.",
                    ));
                }
            }
            accounted += volume(&cut)?;
            pieces.extend(flat);
        }
        for b in &m.bends {
            if !foreign.is_empty() {
                intact(bodies, &b.fold, &names, &self.feature_name(b.feature), "bend")?;
            }
            accounted += volume(&b.fold)?;
            pieces.extend(b.flat.iter().cloned());
        }
        if (accounted - part).abs() > 1e-6 * part.max(1.0) {
            return Err(if foreign.is_empty() {
                Cause::told(
                    "the flat pattern does not match the part's shape",
                    "This is a fault in AnvilCAD; please report it with the part.",
                )
            } else {
                Cause::told(
                    format!("{names} adds material that is not part of the sheet, which cannot be laid flat"),
                    "Make the part from sheet-metal features only, or suppress those features to see the flat pattern.",
                )
            });
        }
        let outline = outline(&pieces);
        let area = volume(&pieces)? / t;
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = DVec2::splat(f64::NEG_INFINITY);
        for p in outline.iter().flat_map(curve_points) {
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let bends = m
            .bends
            .iter()
            .enumerate()
            .map(|(i, b)| BendLine {
                tag: format!("B{}", i + 1),
                a: b.line[0],
                b: b.line[1],
                up: b.up,
                angle: b.angle.to_degrees(),
                radius: b.radius,
                allowance: b.allowance,
                feature: self.feature_name(b.feature),
            })
            .collect();
        Ok(FlatPattern {
            thickness: t,
            k_factor: sheet.k_factor,
            pieces,
            to_world: fixed.to_world,
            outline,
            bends,
            area,
            min: lo,
            max: hi,
        })
    }
}

fn prefixed(name: &str, why: &Cause) -> Cause {
    match why {
        Cause::Told { cause, suggestion } => {
            Cause::told(format!("the flat pattern cannot follow {name}: {cause}"), suggestion.clone())
        }
        other => Cause::told(
            format!("the flat pattern cannot follow {name}: {}", text(other)),
            "Undo the last change.",
        ),
    }
}

/// A cause as one line of text, for a message or its details.
fn text(c: &Cause) -> String {
    match c {
        Cause::Plain(s) => s.clone(),
        Cause::Told { cause, .. } | Cause::Detailed { cause, .. } | Cause::Open { cause, .. } => {
            cause.clone()
        }
        Cause::Profile(e) => e.to_string(),
        Cause::Build(e) => e.to_string(),
        Cause::Blend(e) => e.to_string(),
        Cause::Shell(e) => e.to_string(),
        Cause::Offset(e) => e.to_string(),
        Cause::Kernel(e) => e.to_string(),
    }
}

/// Why there is no flat pattern, for the user: what went wrong, what to try, and any
/// technical detail.
pub fn describe(c: &Cause) -> (String, String, Option<String>) {
    match c {
        Cause::Told { cause, suggestion } | Cause::Open { cause, suggestion, .. } => {
            (cause.clone(), suggestion.clone(), None)
        }
        Cause::Detailed { cause, suggestion, details } => {
            (cause.clone(), suggestion.clone(), Some(details.clone()))
        }
        other => (
            "the part could not be laid flat".into(),
            "Undo the last change, or suppress features until the flat pattern shows.".into(),
            Some(text(other)),
        ),
    }
}

fn couldnt(names: &str, e: Cause) -> Cause {
    Cause::detailed(
        format!("the flat pattern could not work out where {names} cuts the sheet"),
        "Suppress those features to see the flat pattern, and report the part.",
        text(&e),
    )
}

/// Refuses when the part does not fill `fold`: a cut has reached into a bend or a run.
fn intact(
    bodies: &[ExactBody],
    fold: &[ExactBody],
    names: &str,
    owner: &str,
    what: &str,
) -> Result<(), Cause> {
    let full = volume(fold)?;
    let kept = volume(&intersect(bodies, fold).map_err(|e| couldnt(names, e))?)?;
    if (kept - full).abs() > 1e-6 * full.max(1.0) {
        return Err(Cause::told(
            format!("{names} cuts into the {what} of {owner}, and the flat pattern cannot unroll a cut across a {what} yet"),
            format!("Keep cuts and holes clear of the {what}, or suppress them to see the flat pattern."),
        ));
    }
    Ok(())
}

/// Whether a flat piece is the sheet cut square through: every face is the top, the
/// bottom, or a face standing square to them.
fn square_through(p: &ExactBody, t: f64) -> bool {
    p.faces.iter().all(|f| {
        let pts: Vec<DVec3> = f
            .loops()
            .flat_map(|l| l.coedges.iter())
            .filter_map(|c| p.edge(c.edge))
            .flat_map(|e| [e.start, e.end])
            .filter_map(|v| p.vertex(v))
            .map(|v| v.point)
            .collect();
        match &f.surface {
            brep::Surface::Plane { frame } => {
                let n = frame.z;
                if n.z.abs() > 1.0 - 1e-9 {
                    let z = frame.origin.z;
                    z.abs() < 1e-6 || (z + t).abs() < 1e-6
                } else {
                    n.z.abs() < 1e-9
                }
            }
            brep::Surface::Cylinder { frame, .. } => frame.z.z.abs() > 1.0 - 1e-9,
            _ => pts.iter().all(|q| f.normal_at(*q).z.abs() < 1e-6),
        }
    })
}

/// The flat pieces' outline, as seen on their top faces: edges two pieces share are
/// dropped.
fn outline(pieces: &[ExactBody]) -> Vec<FlatCurve> {
    let mut lines: Vec<(DVec2, DVec2)> = Vec::new();
    let mut out = Vec::new();
    for p in pieces {
        for f in &p.faces {
            let brep::Surface::Plane { frame } = &f.surface else { continue };
            if f.normal_at(frame.origin).z < 1.0 - 1e-9 || frame.origin.z.abs() > 1e-6 {
                continue;
            }
            for c in f.loops().flat_map(|l| l.coedges.iter()) {
                let Some(e) = p.edge(c.edge) else { continue };
                let (Some(s), Some(en)) = (p.vertex(e.start), p.vertex(e.end)) else { continue };
                let (a, b) = (s.point.truncate(), en.point.truncate());
                match &e.curve {
                    brep::geom::Curve::Line { .. } => {
                        lines.push(if c.reversed { (b, a) } else { (a, b) });
                    }
                    brep::geom::Curve::Circle { frame, radius } => {
                        let center = frame.origin.truncate();
                        let span = e.t1 - e.t0;
                        if (span.abs() - std::f64::consts::TAU).abs() < 1e-9 {
                            out.push(FlatCurve::Circle { center, radius: *radius });
                        } else {
                            // Counter-clockwise seen from above.
                            let ccw = frame.z.z > 0.0;
                            let (from, to) = if (span > 0.0) == ccw { (a, b) } else { (b, a) };
                            let start = (from - center).y.atan2((from - center).x);
                            let mut sweep = (to - center).y.atan2((to - center).x) - start;
                            while sweep <= 0.0 {
                                sweep += std::f64::consts::TAU;
                            }
                            out.push(FlatCurve::Arc { center, radius: *radius, start, sweep });
                        }
                    }
                    curve => {
                        let n = 64;
                        let pts = (0..=n)
                            .map(|i| curve.eval(e.t0 + (e.t1 - e.t0) * i as f64 / n as f64).truncate())
                            .collect();
                        out.push(FlatCurve::Polyline(pts));
                    }
                }
            }
        }
    }
    out.splice(0..0, net_lines(&lines).into_iter().map(|(a, b)| FlatCurve::Line { a, b }));
    out
}

/// Directed line segments with the ones running both ways over the same stretch
/// cancelled, as where two flat pieces meet.
fn net_lines(lines: &[(DVec2, DVec2)]) -> Vec<(DVec2, DVec2)> {
    // Group by the infinite line each lies on: a canonical direction and offset.
    let mut groups: Vec<Carrier> = Vec::new();
    for &(a, b) in lines {
        let Some(d) = (b - a).try_normalize() else { continue };
        let canon = if d.x > 1e-9 || (d.x.abs() <= 1e-9 && d.y > 0.0) { d } else { -d };
        let sign = if canon.dot(d) > 0.0 { 1 } else { -1 };
        let n = canon.perp();
        let off = n.dot(a);
        let (sa, sb) = (canon.dot(a), canon.dot(b));
        let span = (sa.min(sb), sa.max(sb), sign);
        match groups.iter_mut().find(|g| (g.0 - canon).length() < 1e-9 && (g.1 - off).abs() < TOL) {
            Some(g) => g.2.push(span),
            None => groups.push((canon, off, vec![span])),
        }
    }
    let mut out = Vec::new();
    for (canon, off, spans) in groups {
        let mut cuts: Vec<f64> = spans.iter().flat_map(|s| [s.0, s.1]).collect();
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() < TOL);
        let at = |s: f64| canon.perp() * off + canon * s;
        let mut run: Option<(f64, f64, i32)> = None;
        for win in cuts.windows(2) {
            let (s0, s1) = (win[0], win[1]);
            let mid = 0.5 * (s0 + s1);
            let net: i32 = spans.iter().filter(|s| s.0 < mid && mid < s.1).map(|s| s.2).sum();
            let net = net.signum();
            run = match run {
                Some((r0, _, rs)) if rs == net => Some((r0, s1, rs)),
                Some((r0, r1, rs)) => {
                    if rs != 0 {
                        out.push(if rs > 0 { (at(r0), at(r1)) } else { (at(r1), at(r0)) });
                    }
                    Some((s0, s1, net))
                }
                None => Some((s0, s1, net)),
            };
        }
        if let Some((r0, r1, rs)) = run {
            if rs != 0 {
                out.push(if rs > 0 { (at(r0), at(r1)) } else { (at(r1), at(r0)) });
            }
        }
    }
    out
}

/// Points on a curve, enough to bound it.
fn curve_points(c: &FlatCurve) -> Vec<DVec2> {
    match c {
        FlatCurve::Line { a, b } => vec![*a, *b],
        FlatCurve::Circle { center, radius } => {
            vec![*center - DVec2::splat(*radius), *center + DVec2::splat(*radius)]
        }
        FlatCurve::Arc { center, radius, start, sweep } => {
            let mut pts = vec![
                *center + DVec2::from_angle(*start) * *radius,
                *center + DVec2::from_angle(start + sweep) * *radius,
            ];
            // The quadrant points the arc passes.
            for q in 0..8 {
                let a = q as f64 * std::f64::consts::FRAC_PI_2;
                let rel = (a - start).rem_euclid(std::f64::consts::TAU);
                if rel <= *sweep {
                    pts.push(*center + DVec2::from_angle(a) * *radius);
                }
            }
            pts
        }
        FlatCurve::Polyline(p) => p.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_edges_cancel() {
        let p = |x: f64, y: f64| DVec2::new(x, y);
        // Two unit squares side by side, counter-clockwise: their shared side cancels.
        let mut lines = vec![
            (p(0., 0.), p(1., 0.)),
            (p(1., 0.), p(1., 1.)),
            (p(1., 1.), p(0., 1.)),
            (p(0., 1.), p(0., 0.)),
        ];
        lines.extend([
            (p(1., 0.), p(2., 0.)),
            (p(2., 0.), p(2., 1.)),
            (p(2., 1.), p(1., 1.)),
            (p(1., 1.), p(1., 0.)),
        ]);
        let net = net_lines(&lines);
        assert_eq!(net.len(), 4, "{net:?}");
        assert!(net.contains(&(p(0., 0.), p(2., 0.))));
        assert!(net.contains(&(p(2., 1.), p(0., 1.))));
        // A short piece against a long side leaves the rest of the long side.
        let net = net_lines(&[(p(0., 0.), p(3., 0.)), (p(2., 0.), p(1., 0.))]);
        assert_eq!(net, vec![(p(0., 0.), p(1., 0.)), (p(2., 0.), p(3., 0.))]);
    }

    #[test]
    fn bend_table_names_cannot_become_formulas() {
        let bend = |feature: &str| BendLine {
            tag: "B1".into(),
            a: DVec2::ZERO,
            b: DVec2::X,
            up: true,
            angle: 90.0,
            radius: 2.0,
            allowance: 3.0,
            feature: feature.into(),
        };
        let fp = FlatPattern {
            thickness: 1.0,
            k_factor: 0.5,
            pieces: Vec::new(),
            to_world: Motion::world(),
            outline: Vec::new(),
            bends: vec![bend("=SUM(A1)"), bend("Flange, \"big\"")],
            area: 0.0,
            min: DVec2::ZERO,
            max: DVec2::ZERO,
        };
        let csv = fp.bend_table_csv();
        let rows: Vec<&str> = csv.lines().collect();
        assert_eq!(rows[1], "B1,UP,90,2,0.5,3,'=SUM(A1)");
        assert_eq!(rows[2], "B1,UP,90,2,0.5,3,\"Flange, \"\"big\"\"\"");
    }

    #[test]
    fn motions_compose_and_invert() {
        let m = Motion { origin: DVec3::new(1.0, 2.0, 3.0), x: DVec3::Y, y: DVec3::Z, z: DVec3::X };
        let p = DVec3::new(0.3, -0.7, 5.0);
        let back = inverse(&m).apply_point(m.apply_point(p));
        assert!((back - p).length() < 1e-12);
        let mm = compose(&m, &m);
        assert!((mm.apply_point(p) - m.apply_point(m.apply_point(p))).length() < 1e-12);
    }
}
