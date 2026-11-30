//! The outline a round tool leaves when it follows single-line strokes: the union of a
//! disc at every stroke point and a rectangle along every stroke segment, all of the
//! tool's radius. The result is exact lines and arcs, so engraved text extrudes and cuts
//! on exact profiles (`docs/re/sketch-entities.md`, "Text", single-line fonts).
//!
//! The union is found the classic way: every shape's boundary is split wherever another
//! shape's boundary meets it, the pieces inside another shape are dropped, and the rest
//! are joined end to end into loops. Outer loops come out counter-clockwise and holes
//! clockwise. Where two shapes share a stretch of boundary (strokes that overlap along a
//! line), the stretch is kept once if both shapes lie on the same side of it and dropped
//! if they lie on opposite sides.

use crate::curve::{intersect, Curve2};
use anvil_kernel::profile::Seg2;
use anvil_kernel::{v2, Vec2};
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug)]
enum Shape {
    Disc {
        c: Vec2,
        r: f64,
    },
    /// The rectangle of half-width `r` along the segment from `a` to `b`.
    Rect {
        a: Vec2,
        b: Vec2,
        r: f64,
    },
}

impl Shape {
    /// The boundary, counter-clockwise.
    fn boundary(&self) -> Vec<Curve2> {
        match *self {
            Shape::Disc { c, r } => vec![Curve2::Circle { c, r }],
            Shape::Rect { a, b, r } => {
                let n = (b - a).normalized().perp() * r;
                let q = [a - n, b - n, b + n, a + n];
                (0..4).map(|i| Curve2::Line { a: q[i], b: q[(i + 1) % 4] }).collect()
            }
        }
    }

    /// Signed distance-like measure: negative inside, zero on the boundary, positive
    /// outside. Near the boundary it is the true distance.
    fn sdist(&self, p: Vec2) -> f64 {
        match *self {
            Shape::Disc { c, r } => p.distance(c) - r,
            Shape::Rect { a, b, r } => {
                let len = a.distance(b);
                let d = (b - a) / len;
                let u = (p - a).dot(d);
                let w = (p - a).dot(d.perp());
                (-u).max(u - len).max(w.abs() - r)
            }
        }
    }

    /// Outward normal of the boundary nearest `p` (for a point on or near it).
    fn normal(&self, p: Vec2) -> Vec2 {
        match *self {
            Shape::Disc { c, .. } => (p - c).normalized(),
            Shape::Rect { a, b, r } => {
                let len = a.distance(b);
                let d = (b - a) / len;
                let u = (p - a).dot(d);
                let w = (p - a).dot(d.perp());
                let terms = [(-u, d * -1.0), (u - len, d), (w.abs() - r, d.perp() * w.signum())];
                terms.iter().fold(terms[0], |best, t| if t.0 > best.0 { *t } else { best }).1
            }
        }
    }

    fn bbox(&self) -> (Vec2, Vec2) {
        match *self {
            Shape::Disc { c, r } => (c - v2(r, r), c + v2(r, r)),
            Shape::Rect { a, b, r } => {
                (v2(a.x.min(b.x) - r, a.y.min(b.y) - r), v2(a.x.max(b.x) + r, a.y.max(b.y) + r))
            }
        }
    }
}

fn boxes_meet(a: (Vec2, Vec2), b: (Vec2, Vec2), slack: f64) -> bool {
    a.0.x <= b.1.x + slack && b.0.x <= a.1.x + slack && a.0.y <= b.1.y + slack && b.0.y <= a.1.y + slack
}

/// One piece of a shape's boundary between two split points.
struct Piece {
    seg: Seg2,
    start: Vec2,
    end: Vec2,
    /// Unit tangent at the start and at the end, in the direction of travel.
    t0: Vec2,
    t1: Vec2,
}

/// The outline of a round tool of radius `r` following `strokes` (each a run of points
/// the pen visits in order), as closed loops of lines and arcs with the given `source`.
/// `None` if the pieces could not be joined into loops, which only happens with
/// degenerate input.
pub(crate) fn outline(strokes: &[Vec<Vec2>], r: f64, source: u32) -> Option<Vec<Vec<Seg2>>> {
    let scale = strokes.iter().flatten().fold(r, |m, p| m.max(p.x.abs()).max(p.y.abs()));
    let eps = 1e-9 * scale;
    let shapes = shapes(strokes, r, eps);
    if shapes.is_empty() {
        return Some(Vec::new());
    }
    let curves: Vec<Vec<Curve2>> = shapes.iter().map(Shape::boundary).collect();
    let boxes: Vec<(Vec2, Vec2)> = shapes.iter().map(Shape::bbox).collect();

    let mut pieces = Vec::new();
    for (i, own) in curves.iter().enumerate() {
        for c in own {
            // Parameters where other boundaries meet this curve, or end on it.
            let mut ts = Vec::new();
            for (j, other) in curves.iter().enumerate() {
                if j == i || !boxes_meet(boxes[i], boxes[j], 4.0 * eps) {
                    continue;
                }
                for o in other {
                    for p in intersect(c, o, eps) {
                        ts.push(c.param(p));
                    }
                    if let Curve2::Line { a, b } = *o {
                        for p in [a, b] {
                            if on_curve(c, p, 16.0 * eps) {
                                ts.push(c.param(p));
                            }
                        }
                    }
                }
            }
            split(c, ts, eps, source, i, &mut pieces);
        }
    }
    // Keep only the pieces that are on the union's boundary.
    let kept: Vec<Piece> =
        pieces.into_iter().filter(|(i, p)| keep(*i, p, &shapes, &boxes, eps)).map(|(_, p)| p).collect();
    chain(kept, 64.0 * eps)
}

/// The discs and rectangles the tool covers, with repeated points and segments merged.
fn shapes(strokes: &[Vec<Vec2>], r: f64, eps: f64) -> Vec<Shape> {
    let mut points: Vec<Vec2> = Vec::new();
    let mut segs: Vec<(Vec2, Vec2)> = Vec::new();
    let same = |p: Vec2, q: Vec2| p.distance(q) <= eps;
    for s in strokes {
        for &p in s {
            if !points.iter().any(|&q| same(p, q)) {
                points.push(p);
            }
        }
        for w in s.windows(2) {
            let (a, b) = (w[0], w[1]);
            if same(a, b) {
                continue;
            }
            if !segs.iter().any(|&(c, d)| (same(a, c) && same(b, d)) || (same(a, d) && same(b, c))) {
                segs.push((a, b));
            }
        }
    }
    let mut out: Vec<Shape> = points.into_iter().map(|c| Shape::Disc { c, r }).collect();
    out.extend(segs.into_iter().map(|(a, b)| Shape::Rect { a, b, r }));
    out
}

fn on_curve(c: &Curve2, p: Vec2, tol: f64) -> bool {
    match *c {
        Curve2::Line { a, b } => {
            let d = b - a;
            let len = d.length();
            len > 0.0 && (p - a).cross(d).abs() / len <= tol && c.contains(p, tol)
        }
        Curve2::Circle { c, r } | Curve2::Arc { c, r, .. } => (p.distance(c) - r).abs() <= tol,
    }
}

/// Splits curve `c`, a boundary curve of shape `owner`, at parameters `ts` and appends
/// the pieces.
fn split(c: &Curve2, mut ts: Vec<f64>, eps: f64, source: u32, owner: usize, out: &mut Vec<(usize, Piece)>) {
    match *c {
        Curve2::Line { a, b } => {
            let len = a.distance(b);
            ts.retain(|t| *t > eps / len && *t < 1.0 - eps / len);
            ts.push(0.0);
            ts.push(1.0);
            ts.sort_by(f64::total_cmp);
            ts.dedup_by(|x, y| (*x - *y) * len <= eps);
            let d = (b - a) / len;
            for w in ts.windows(2) {
                let (p, q) = (c.at(w[0]), c.at(w[1]));
                if p.distance(q) > eps {
                    out.push((
                        owner,
                        Piece { seg: Seg2::Line { a: p, b: q, source }, start: p, end: q, t0: d, t1: d },
                    ));
                }
            }
        }
        Curve2::Circle { c, r } => {
            let mut ts: Vec<f64> = ts.into_iter().map(|t| t.rem_euclid(TAU)).collect();
            ts.sort_by(f64::total_cmp);
            ts.dedup_by(|x, y| (*x - *y) * r <= eps);
            if ts.len() > 1 && (ts[0] + TAU - ts[ts.len() - 1]) * r <= eps {
                ts.pop();
            }
            let arc = |start: f64, sweep: f64| {
                let (p, q) = (c + Vec2::from_angle(start) * r, c + Vec2::from_angle(start + sweep) * r);
                Piece {
                    seg: Seg2::Arc { center: c, radius: r, start, sweep, source },
                    start: p,
                    end: q,
                    t0: Vec2::from_angle(start).perp(),
                    t1: Vec2::from_angle(start + sweep).perp(),
                }
            };
            match ts.len() {
                0 => out.push((owner, arc(0.0, TAU))),
                1 => out.push((owner, arc(ts[0], TAU))),
                n => {
                    for k in 0..n {
                        let (s, e) = (ts[k], if k + 1 < n { ts[k + 1] } else { ts[0] + TAU });
                        out.push((owner, arc(s, e - s)));
                    }
                }
            }
        }
        // Shapes have no arcs on their boundaries.
        Curve2::Arc { .. } => {}
    }
}

fn midpoint(p: &Piece) -> Vec2 {
    match p.seg {
        Seg2::Arc { center, radius, start, sweep, .. } => {
            center + Vec2::from_angle(start + 0.5 * sweep) * radius
        }
        _ => (p.start + p.end) * 0.5,
    }
}

/// Whether a piece of shape `i`'s boundary is on the union's boundary.
fn keep(i: usize, p: &Piece, shapes: &[Shape], boxes: &[(Vec2, Vec2)], eps: f64) -> bool {
    let m = midpoint(p);
    let tol = 16.0 * eps;
    let mbox = (m, m);
    // The piece's outward normal: to the right of travel on a counter-clockwise boundary.
    let tm = match p.seg {
        Seg2::Arc { start, sweep, .. } => Vec2::from_angle(start + 0.5 * sweep).perp(),
        _ => p.t0,
    };
    let out_n = v2(tm.y, -tm.x);
    for (j, s) in shapes.iter().enumerate() {
        if j == i || !boxes_meet(boxes[j], mbox, tol) {
            continue;
        }
        let d = s.sdist(m);
        if d < -tol {
            return false;
        }
        if d <= tol {
            // On the other shape's boundary too.
            let same_side = s.normal(m).dot(out_n) > 0.0;
            if !same_side || j < i {
                return false;
            }
        }
    }
    true
}

/// Joins pieces end to end into closed loops. At a point where several pieces could
/// follow, the one turning furthest clockwise is taken, which keeps loops that only
/// touch at a point apart.
fn chain(pieces: Vec<Piece>, tol: f64) -> Option<Vec<Vec<Seg2>>> {
    let n = pieces.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| pieces[a].start.x.total_cmp(&pieces[b].start.x));
    let xs: Vec<f64> = order.iter().map(|&k| pieces[k].start.x).collect();
    let mut used = vec![false; n];
    let mut loops = Vec::new();
    for first in 0..n {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut segs = vec![pieces[first].seg];
        let mut cur = first;
        let mut steps = 0;
        while pieces[cur].end.distance(pieces[first].start) > tol {
            steps += 1;
            if steps > n {
                return None;
            }
            let end = pieces[cur].end;
            let lo = xs.partition_point(|&x| x < end.x - tol);
            let hi = xs.partition_point(|&x| x <= end.x + tol);
            let t_in = pieces[cur].t1;
            let next = order[lo..hi]
                .iter()
                .copied()
                .filter(|&k| !used[k] && pieces[k].start.distance(end) <= tol)
                .min_by(|&a, &b| turn(t_in, pieces[a].t0).total_cmp(&turn(t_in, pieces[b].t0)))?;
            used[next] = true;
            segs.push(pieces[next].seg);
            cur = next;
        }
        loops.push(merge(segs));
    }
    Some(loops)
}

/// Signed turn from direction `a` to direction `b`, in (-π, π]; negative is clockwise.
fn turn(a: Vec2, b: Vec2) -> f64 {
    a.cross(b).atan2(a.dot(b))
}

/// Joins neighbouring pieces of the same line or circle, so a loop has as few segments
/// (and an extruded loop as few faces) as its shape needs.
fn merge(segs: Vec<Seg2>) -> Vec<Seg2> {
    let mut out: Vec<Seg2> = Vec::with_capacity(segs.len());
    for s in segs {
        if let Some(last) = out.last_mut() {
            if let Some(joined) = join(last, &s) {
                *last = joined;
                continue;
            }
        }
        out.push(s);
    }
    // The loop may also join across its start.
    while out.len() > 1 {
        let (first, last) = (out[0], out[out.len() - 1]);
        match join(&last, &first) {
            Some(j) => {
                out.pop();
                out[0] = j;
            }
            None => break,
        }
    }
    out
}

fn join(a: &Seg2, b: &Seg2) -> Option<Seg2> {
    match (*a, *b) {
        (Seg2::Line { a: p, b: q, source }, Seg2::Line { a: q2, b: r, .. }) => {
            let (d1, d2) = (q - p, r - q2);
            let collinear = d1.cross(d2).abs() <= 1e-9 * d1.length() * d2.length() && d1.dot(d2) > 0.0;
            collinear.then_some(Seg2::Line { a: p, b: r, source })
        }
        (
            Seg2::Arc { center, radius, start, sweep, source },
            Seg2::Arc { center: c2, radius: r2, start: s2, sweep: w2, .. },
        ) => {
            let same = center.distance(c2) <= 1e-9 * radius.max(1.0)
                && (radius - r2).abs() <= 1e-9 * radius.max(1.0);
            let meets =
                ((start + sweep - s2).rem_euclid(TAU)).min(TAU - (start + sweep - s2).rem_euclid(TAU)) < 1e-9;
            (same && meets && sweep * w2 > 0.0 && (sweep + w2).abs() <= TAU + 1e-9).then_some(Seg2::Arc {
                center,
                radius,
                start,
                sweep: sweep + w2,
                source,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::profile::Loop2;
    use std::f64::consts::PI;

    fn area(loops: &[Vec<Seg2>]) -> f64 {
        loops.iter().map(|l| Loop2::new(l.clone()).signed_area()).sum()
    }

    #[test]
    fn single_segment_is_a_stadium() {
        let out = outline(&[vec![v2(0.0, 0.0), v2(10.0, 0.0)]], 1.0, 7).expect("outline");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 4, "{:?}", out[0]);
        assert!((area(&out) - (20.0 + PI)).abs() < 1e-9, "{}", area(&out));
        assert!(out[0].iter().all(|s| s.source() == 7));
    }

    #[test]
    fn corner_is_rounded_outside_and_sharp_inside() {
        // An L: two segments of length 10 meeting square, tool radius 1.
        let out = outline(&[vec![v2(0.0, 10.0), v2(0.0, 0.0), v2(10.0, 0.0)]], 1.0, 0).expect("outline");
        assert_eq!(out.len(), 1);
        // The rectangles cover 20 + 20 - 1 (their 1 x 1 overlap), the free ends add half
        // a disc each, and the corner disc adds the quarter outside both rectangles.
        let expect = 39.0 + 0.5 * PI + 0.5 * PI + 0.25 * PI;
        assert!((area(&out) - expect).abs() < 1e-9, "{} vs {}", area(&out), expect);
    }

    #[test]
    fn closed_ring_has_a_hole() {
        // A square ring of side 10, tool radius 1.
        let sq = vec![v2(0.0, 0.0), v2(10.0, 0.0), v2(10.0, 10.0), v2(0.0, 10.0), v2(0.0, 0.0)];
        let out = outline(&[sq], 1.0, 0).expect("outline");
        assert_eq!(out.len(), 2, "{out:?}");
        let areas: Vec<f64> = out.iter().map(|l| Loop2::new(l.clone()).signed_area()).collect();
        // Outer: 12 x 12 with the corners rounded (radius 1): 144 - 4 + π. Hole: 8 x 8.
        let outer = areas.iter().copied().fold(f64::MIN, f64::max);
        let hole = areas.iter().copied().fold(f64::MAX, f64::min);
        assert!((outer - (144.0 - 4.0 + PI)).abs() < 1e-9, "{outer}");
        assert!((hole + 64.0).abs() < 1e-9, "{hole}");
    }

    #[test]
    fn overlapping_collinear_strokes_count_once() {
        let out = outline(&[vec![v2(0.0, 0.0), v2(6.0, 0.0)], vec![v2(10.0, 0.0), v2(3.0, 0.0)]], 0.5, 0)
            .expect("outline");
        assert_eq!(out.len(), 1);
        assert!((area(&out) - (10.0 + 0.25 * PI)).abs() < 1e-9, "{}", area(&out));
    }

    #[test]
    fn crossing_strokes_make_one_region() {
        // A plus sign: arms of 5 each way, tool radius 0.5.
        let out = outline(&[vec![v2(-5.0, 0.0), v2(5.0, 0.0)], vec![v2(0.0, -5.0), v2(0.0, 5.0)]], 0.5, 0)
            .expect("outline");
        assert_eq!(out.len(), 1);
        let expect = 2.0 * (10.0 + 0.25 * PI) - 1.0;
        assert!((area(&out) - expect).abs() < 1e-9, "{}", area(&out));
    }
}
