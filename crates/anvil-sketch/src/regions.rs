//! Turns sketch geometry into closed kernel profiles (outer loops with holes).

use crate::ellipse::Ellipse2;
use crate::sketch::{Constraint, EntityId, Geom, PointId, Sketch};
use anvil_kernel::profile::{point_in_polygon, Loop2, Profile, Seg2};
use anvil_kernel::Vec2;
use std::f64::consts::TAU;

#[derive(Clone, Debug, PartialEq)]
pub enum ProfileError {
    /// No closed geometry at all.
    Empty,
    /// A contour endpoint is not connected to exactly one other segment.
    OpenContour { point: PointId },
    /// A point joins three or more segments.
    Branching { point: PointId },
    /// Two contours (or one contour with itself) cross.
    SelfIntersecting,
    /// Text entity `entity` cannot be laid out.
    Text { entity: EntityId, error: crate::text::TextError },
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileError::Empty => write!(f, "sketch contains no closed contours"),
            ProfileError::OpenContour { point } => {
                write!(f, "open contour: point {point} is not connected")
            }
            ProfileError::Branching { point } => {
                write!(f, "contour branches at point {point}")
            }
            ProfileError::SelfIntersecting => write!(f, "contours intersect each other"),
            ProfileError::Text { error, .. } => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ProfileError {}

const MERGE_TOL: f64 = 1e-6;

impl Sketch {
    /// Groups points that are coincident, by constraint or by position.
    fn point_roots(&self) -> Vec<PointId> {
        let n = self.points.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        let union = |p: &mut Vec<usize>, a: usize, b: usize| {
            let (ra, rb) = (find(p, a), find(p, b));
            if ra != rb {
                p[ra.max(rb)] = ra.min(rb);
            }
        };
        for c in &self.constraints {
            if let Constraint::Coincident { p, q } = *c {
                union(&mut parent, p, q);
            }
        }
        for i in 0..n {
            for j in i + 1..n {
                if self.pos(i).distance(self.pos(j)) < MERGE_TOL {
                    union(&mut parent, i, j);
                }
            }
        }
        (0..n).map(|i| find(&mut parent, i)).collect()
    }

    /// The loose ends of the sketch's curves, which leave its outline open: each point
    /// (standing for every point coincident with it) where exactly one curve ends, in
    /// order. Construction geometry is left out, as [`Sketch::loops`] leaves it out.
    pub fn open_ends(&self) -> Vec<PointId> {
        let roots = self.point_roots();
        let mut ends: std::collections::BTreeMap<PointId, usize> = Default::default();
        for e in self.entities.iter().filter(|e| !e.construction) {
            // Circles and whole ellipses have no ends.
            let Some([a, b]) = e.ends() else { continue };
            let (a, b) = (roots[a], roots[b]);
            // A line whose ends coincide is skipped, as it is for loops; an arc, partial
            // ellipse or spline whose ends coincide is a closed curve.
            if a != b {
                *ends.entry(a).or_default() += 1;
                *ends.entry(b).or_default() += 1;
            }
        }
        ends.into_iter().filter(|&(_, n)| n == 1).map(|(p, _)| p).collect()
    }

    /// Closed loops formed by non-construction geometry, each oriented arbitrarily.
    pub fn loops(&self) -> Result<Vec<Loop2>, ProfileError> {
        let roots = self.point_roots();
        let mut loops = Vec::new();

        // Edges between point groups: (entity, start root, end root).
        let mut edges: Vec<(usize, usize, usize)> = Vec::new();
        for (ei, e) in self.entities.iter().enumerate() {
            if e.construction {
                continue;
            }
            match e.geom {
                Geom::Circle { c, r } => {
                    if r > MERGE_TOL {
                        loops.push(Loop2::circle(self.pos(c), r, ei as u32));
                    }
                }
                Geom::Line { a, b } => {
                    if roots[a] != roots[b] {
                        edges.push((ei, roots[a], roots[b]));
                    }
                }
                Geom::Arc { a, b, .. } | Geom::EllipseArc { a, b, .. } => {
                    edges.push((ei, roots[a], roots[b]))
                }
                // A spline whose ends meet closes on itself, as a whole arc does.
                Geom::Spline { .. } | Geom::ControlSpline { .. } => {
                    if let Some([a, b]) = e.ends() {
                        edges.push((ei, roots[a], roots[b]));
                    }
                }
                // Text is closed loops of its own, apart from the other curves.
                Geom::Text { at, ref text } => {
                    let l = crate::text::layout(text, self.pos(at), ei as u32)
                        .map_err(|error| ProfileError::Text { entity: ei, error })?;
                    loops.extend(l.loops);
                }
                Geom::Ellipse { .. } => {
                    if let Some((el, _, _)) = crate::ellipse::of(self, ei) {
                        if el.r1 > MERGE_TOL && el.r2 > MERGE_TOL {
                            loops.push(Loop2::new(vec![Seg2::Ellipse {
                                center: el.c,
                                a: el.r1,
                                b: el.r2,
                                rotation: el.rotation,
                                start: 0.0,
                                sweep: TAU,
                                source: ei as u32,
                            }]));
                        }
                    }
                }
            }
        }

        let mut incident: std::collections::HashMap<usize, Vec<usize>> = Default::default();
        for (k, &(_, s, t)) in edges.iter().enumerate() {
            incident.entry(s).or_default().push(k);
            incident.entry(t).or_default().push(k);
        }
        for (&node, list) in &incident {
            if list.len() == 1 {
                return Err(ProfileError::OpenContour { point: node });
            }
            if list.len() > 2 {
                return Err(ProfileError::Branching { point: node });
            }
        }

        let mut used = vec![false; edges.len()];
        for start in 0..edges.len() {
            if used[start] {
                continue;
            }
            let mut segs = Vec::new();
            let mut k = start;
            let mut from = edges[start].1;
            loop {
                used[k] = true;
                let (ei, s, t) = edges[k];
                let forward = s == from;
                self.push_segments(ei, forward, &mut segs);
                let to = if forward { t } else { s };
                // Full arcs (start == end) close on themselves.
                let next = incident[&to].iter().copied().find(|&j| j != k && !used[j]);
                match next {
                    Some(j) => {
                        k = j;
                        from = to;
                    }
                    None => break,
                }
            }
            loops.push(Loop2::new(segs));
        }
        Ok(loops)
    }

    /// The boundary segments entity `ei` describes, from its first end to its second: one
    /// for most entities, a spline's Bézier spans for a spline. Empty for a missing
    /// entity or a spline that has no curve (its points coincide).
    pub fn segments_of(&self, ei: usize) -> Vec<Seg2> {
        let mut out = Vec::new();
        match self.entities.get(ei).map(|e| &e.geom) {
            Some(Geom::Spline { .. } | Geom::ControlSpline { .. }) => self.push_segments(ei, true, &mut out),
            Some(Geom::Text { at, text }) => {
                if let Ok(l) = crate::text::layout(text, self.pos(*at), ei as u32) {
                    out.extend(l.loops.into_iter().flat_map(|l| l.segs));
                }
            }
            Some(_) => out.extend(self.segment_of(ei)),
            None => {}
        }
        out
    }

    /// Appends the segments of entity `ei` to `out`, run forwards or backwards.
    fn push_segments(&self, ei: usize, forward: bool, out: &mut Vec<Seg2>) {
        if self.entities[ei].is_spline() {
            let Some(sp) = crate::spline::of(self, ei) else { return };
            let source = ei as u32;
            let spans = sp.spans.into_iter().map(|p| Seg2::Cubic { p, source });
            if forward {
                out.extend(spans);
            } else {
                out.extend(spans.rev().map(|s| s.reversed()));
            }
        } else {
            out.push(self.segment(ei, forward));
        }
    }

    /// The boundary segment entity `ei` describes, running from its first end to its
    /// second (counter-clockwise for arcs and partial ellipses), or a whole loop for a
    /// circle or ellipse. `None` for a missing entity, and for a spline, which may be
    /// several segments (see [`Sketch::segments_of`]).
    pub fn segment_of(&self, ei: usize) -> Option<Seg2> {
        let src = ei as u32;
        Some(match self.entities.get(ei)?.geom {
            Geom::Circle { c, r } => {
                Seg2::Arc { center: self.pos(c), radius: r, start: 0.0, sweep: TAU, source: src }
            }
            Geom::Ellipse { c, axis1, axis2 } => {
                let el = Ellipse2::from_points(self.pos(c), self.pos(axis1), self.pos(axis2));
                Seg2::Ellipse {
                    center: el.c,
                    a: el.r1,
                    b: el.r2,
                    rotation: el.rotation,
                    start: 0.0,
                    sweep: TAU,
                    source: src,
                }
            }
            Geom::Spline { .. } | Geom::ControlSpline { .. } | Geom::Text { .. } => return None,
            _ => self.segment(ei, true),
        })
    }

    fn segment(&self, ei: usize, forward: bool) -> Seg2 {
        let seg = match self.entities[ei].geom {
            Geom::Line { a, b } => Seg2::Line { a: self.pos(a), b: self.pos(b), source: ei as u32 },
            Geom::Arc { c, a, b } => {
                let (cc, pa, pb) = (self.pos(c), self.pos(a), self.pos(b));
                let start = (pa - cc).angle();
                let mut sweep = ((pb - cc).angle() - start).rem_euclid(TAU);
                if sweep < 1e-12 {
                    sweep = TAU;
                }
                Seg2::Arc { center: cc, radius: pa.distance(cc), start, sweep, source: ei as u32 }
            }
            Geom::EllipseArc { c, axis1, axis2, a, b } => {
                let el = Ellipse2::from_points(self.pos(c), self.pos(axis1), self.pos(axis2));
                let start = el.param(self.pos(a));
                let sweep = crate::sketch::arc_sweep(start, el.param(self.pos(b)));
                Seg2::Ellipse {
                    center: el.c,
                    a: el.r1,
                    b: el.r2,
                    rotation: el.rotation,
                    start,
                    sweep,
                    source: ei as u32,
                }
            }
            Geom::Circle { .. } | Geom::Ellipse { .. } => {
                unreachable!("circles and ellipses are handled as whole loops")
            }
            // Splines are several segments and go through `push_segments`, and text is
            // loops of its own; a chord, should one ever get here.
            Geom::Spline { .. } | Geom::ControlSpline { .. } | Geom::Text { .. } => {
                let [a, b] = self.entities[ei].ends().unwrap_or([0, 0]);
                Seg2::Line { a: self.pos(a), b: self.pos(b), source: ei as u32 }
            }
        };
        if forward {
            seg
        } else {
            seg.reversed()
        }
    }

    /// Builds extrudable regions: every loop at even nesting depth becomes an outer
    /// boundary, and loops directly inside it become its holes.
    pub fn profiles(&self) -> Result<Vec<Profile>, ProfileError> {
        let loops = self.loops()?;
        if loops.is_empty() {
            return Err(ProfileError::Empty);
        }
        let tol = 0.01;
        let polys: Vec<Vec<Vec2>> = loops.iter().map(|l| l.polyline(tol)).collect();
        if any_crossings(&polys) {
            return Err(ProfileError::SelfIntersecting);
        }
        let areas: Vec<f64> = loops.iter().map(|l| l.signed_area().abs()).collect();
        // A loop is inside another if a point on it is inside the other's polygon.
        let n = loops.len();
        let contains = |outer: usize, inner: usize| -> bool {
            outer != inner && areas[outer] > areas[inner] && {
                let a = polys[inner][0];
                let b = polys[inner][1 % polys[inner].len()];
                point_in_polygon((a + b) * 0.5, &polys[outer])
            }
        };
        let depth: Vec<usize> = (0..n).map(|i| (0..n).filter(|&j| contains(j, i)).count()).collect();
        let mut profiles = Vec::new();
        for i in 0..n {
            if !depth[i].is_multiple_of(2) {
                continue;
            }
            let holes = (0..n)
                .filter(|&j| depth[j] == depth[i] + 1 && contains(i, j))
                .map(|j| loops[j].clone())
                .collect();
            profiles.push(Profile::new(loops[i].clone(), holes));
        }
        Ok(profiles)
    }
}

fn any_crossings(polys: &[Vec<Vec2>]) -> bool {
    // Loops whose boxes are apart cannot cross; text makes many small loops, so this
    // skips most pairs.
    let boxes: Vec<(Vec2, Vec2)> = polys
        .iter()
        .map(|p| {
            p.iter().fold(
                (anvil_kernel::v2(f64::MAX, f64::MAX), anvil_kernel::v2(f64::MIN, f64::MIN)),
                |(lo, hi), q| {
                    (
                        anvil_kernel::v2(lo.x.min(q.x), lo.y.min(q.y)),
                        anvil_kernel::v2(hi.x.max(q.x), hi.y.max(q.y)),
                    )
                },
            )
        })
        .collect();
    let edges = |li: usize| {
        let p = &polys[li];
        let n = p.len();
        (0..n).map(move |i| (i, p[i], p[(i + 1) % n]))
    };
    for la in 0..polys.len() {
        // Within one loop: every pair of edges that are not neighbours.
        let n = polys[la].len();
        for (ia, a0, a1) in edges(la) {
            for (ib, b0, b1) in edges(la).skip(ia + 1) {
                if (ia + 1) % n == ib || (ib + 1) % n == ia {
                    continue; // adjacent segments share an endpoint
                }
                if proper_intersect(a0, a1, b0, b1) {
                    return true;
                }
            }
        }
        for lb in la + 1..polys.len() {
            let (a, b) = (boxes[la], boxes[lb]);
            if a.0.x > b.1.x || b.0.x > a.1.x || a.0.y > b.1.y || b.0.y > a.1.y {
                continue;
            }
            for (_, a0, a1) in edges(la) {
                for (_, b0, b1) in edges(lb) {
                    if proper_intersect(a0, a1, b0, b1) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn proper_intersect(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2) -> bool {
    let d1 = (a1 - a0).cross(b0 - a0);
    let d2 = (a1 - a0).cross(b1 - a0);
    let d3 = (b1 - b0).cross(a0 - b0);
    let d4 = (b1 - b0).cross(a1 - b0);
    let eps = 1e-12;
    ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
}
