//! Assembly drawings: the BOM table and balloons (see `docs/re/drawings.md`, "Assembly
//! drawings, BOM tables and balloons").
//!
//! Both are fed by the assembly's own bill of materials (`anvil-model`
//! [`Assembly::bom`](anvil_model::Assembly::bom)), worked out again whenever the views
//! update, so the table, the balloons and the assembly's Bill of Materials pane always agree.
//! A balloon stores only the component instance it labels and, once dragged, where it
//! sits; its number and where its leader ends are found again every time the sheet is laid
//! out.

use crate::PartData;
use crate::document::Drawing;
use crate::hlr::{LineKind, Path2, ViewGeometry};
use crate::layout::{Align, Note, Pen, PlacedView, SheetPicture, Stroke, text_width};
use anvil_model::assembly::{BomRow, BomView};
use glam::DVec2;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The drawing's BOM table: which view of the bill of materials it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BomTable {
    #[serde(default)]
    pub view: BomView,
}

/// A balloon labelling one component instance in one view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Balloon {
    pub id: u32,
    pub view: u32,
    /// The component instance, by its path of component ids from the top assembly.
    pub component: Vec<u32>,
    /// Where the balloon's centre was dragged to, in model millimetres on the view's plane
    /// (as the view's lines are); `None` while it is placed automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
}

/// An assembly's bill of materials in each of its views, and the instance names of the
/// components its rows list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssemblyBom {
    pub top: Vec<BomRow>,
    pub parts: Vec<BomRow>,
    pub indented: Vec<BomRow>,
    /// Instance names (`arm<1>/link<2>`) by component path.
    pub names: HashMap<Vec<u32>, String>,
}

impl AssemblyBom {
    pub fn rows(&self, view: BomView) -> &[BomRow] {
        match view {
            BomView::TopLevel => &self.top,
            BomView::PartsOnly => &self.parts,
            BomView::Indented => &self.indented,
        }
    }
}

/// The view of the bill of materials balloons are numbered from: the table's, or top-level
/// when the drawing has no table.
pub fn numbering(drawing: &Drawing) -> BomView {
    drawing.bom.map_or(BomView::TopLevel, |t| t.view)
}

/// The rows balloons are numbered from, for an assembly drawing.
pub fn rows<'a>(drawing: &Drawing, part: &'a PartData) -> Option<&'a [BomRow]> {
    part.bom.as_ref().map(|b| b.rows(numbering(drawing)))
}

/// The row that lists the instance at `path`: the row listing it exactly, or else the row
/// listing the deepest subassembly that holds it.
pub fn row_for<'a>(rows: &'a [BomRow], path: &[u32]) -> Option<&'a BomRow> {
    if let Some(r) = rows.iter().find(|r| r.instances.iter().any(|i| i == path)) {
        return Some(r);
    }
    rows.iter()
        .filter_map(|r| {
            let depth = r.instances.iter().filter(|i| path.starts_with(i)).map(|i| i.len()).max()?;
            Some((depth, r))
        })
        .fold(None, |best: Option<(usize, &BomRow)>, (d, r)| match best {
            Some((bd, _)) if bd >= d => best,
            _ => Some((d, r)),
        })
        .map(|(_, r)| r)
}

/// True for the rows Auto Balloons labels: every row but an indented subassembly row whose
/// parts are listed below it.
fn ballooned(rows: &[BomRow], i: usize) -> bool {
    let r = &rows[i];
    !(r.assembly && rows.get(i + 1).is_some_and(|n| n.level > r.level))
}

/// The table's header row height, its item rows' height and their text heights, in sheet
/// millimetres.
const HEADER_ROW: f64 = 8.0;
const ROW: f64 = 7.0;
const HEADER_TEXT: f64 = 2.5;
const ROW_TEXT: f64 = 3.5;
/// The columns: heading and width at the full 180 mm.
const COLUMNS: [(&str, f64); 4] =
    [("ITEM NO.", 18.0), ("PART NUMBER", 52.0), ("DESCRIPTION", 94.0), ("QTY.", 16.0)];

/// The table's height for `rows` item rows.
pub fn table_height(rows: usize) -> f64 {
    HEADER_ROW + rows as f64 * ROW
}

/// The height the drawing's BOM table takes on the sheet: zero for a drawing with no table
/// or of a part.
pub fn table_room(drawing: &Drawing, part: Option<&PartData>) -> f64 {
    match (drawing.bom, part.and_then(|p| p.bom.as_ref())) {
        (Some(t), Some(b)) => table_height(b.rows(t.view).len()),
        _ => 0.0,
    }
}

/// Draws the BOM table of `rows`, `width` wide, its bottom right corner at `corner`.
pub fn draw_table(pic: &mut SheetPicture, rows: &[BomRow], corner: DVec2, width: f64) {
    let k = width / COLUMNS.iter().map(|c| c.1).sum::<f64>();
    let height = table_height(rows.len());
    let (x0, x1, y0) = (corner.x - width, corner.x, corner.y);
    let top = y0 + height;
    let rect =
        |lo: DVec2, hi: DVec2| Path2::Poly(vec![lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y), lo]);
    pic.strokes.push(Stroke {
        pen: Pen::TableBorder,
        path: rect(DVec2::new(x0, y0), DVec2::new(x1, top)),
        view: None,
    });
    // Column edges, left to right.
    let mut edges = vec![x0];
    for c in COLUMNS {
        edges.push(edges[edges.len() - 1] + c.1 * k);
    }
    for x in &edges[1..edges.len() - 1] {
        pic.strokes.push(Stroke {
            pen: Pen::TableGrid,
            path: Path2::Line { a: DVec2::new(*x, y0), b: DVec2::new(*x, top) },
            view: None,
        });
    }
    // The header's bottom edge, then one line between each pair of rows.
    for i in 0..rows.len() {
        let y = top - HEADER_ROW - i as f64 * ROW;
        pic.strokes.push(Stroke {
            pen: Pen::TableGrid,
            path: Path2::Line { a: DVec2::new(x0, y), b: DVec2::new(x1, y) },
            view: None,
        });
    }
    let cell =
        |pic: &mut SheetPicture, col: usize, row_top: f64, row_h: f64, text: &str, h: f64, inset: f64| {
            let (lo, hi) = (edges[col], edges[col + 1]);
            let centred = col == 0 || col == 3;
            let room = hi - lo - 3.0 - inset;
            let (text, th) = crate::layout::fit_text(text, h, room.max(1.0));
            if text.is_empty() {
                return;
            }
            let y = row_top - 0.5 * (row_h + th);
            let (x, align) =
                if centred { (0.5 * (lo + hi), Align::Center) } else { (lo + 1.5 + inset, Align::Left) };
            pic.table.push(Note { pos: DVec2::new(x, y), height: th, text, align });
        };
    for (col, (head, _)) in COLUMNS.iter().enumerate() {
        cell(pic, col, top, HEADER_ROW, head, HEADER_TEXT, 0.0);
    }
    for (i, r) in rows.iter().enumerate() {
        let row_top = top - HEADER_ROW - i as f64 * ROW;
        cell(pic, 0, row_top, ROW, &r.number, ROW_TEXT, 0.0);
        cell(pic, 1, row_top, ROW, &r.part_number, ROW_TEXT, 2.0 * r.level as f64);
        cell(pic, 2, row_top, ROW, &r.description, ROW_TEXT, 0.0);
        cell(pic, 3, row_top, ROW, &r.quantity.to_string(), ROW_TEXT, 0.0);
    }
}

/// A balloon's number height, the room between its circle and the view's box, between
/// balloons on one side, and the attachment dot's radius, in sheet millimetres.
const NUMBER_HEIGHT: f64 = 5.0;
const CLEAR: f64 = 3.0;
const APART: f64 = 2.0;
const DOT: f64 = 0.75;

/// The radius of a balloon round `number`: numbers up to two digits get the same circle.
pub fn balloon_radius(number: &str) -> f64 {
    0.5 * text_width(number).max(text_width("00")) * NUMBER_HEIGHT + 1.5
}

/// A balloon drawn on the sheet, in sheet millimetres.
#[derive(Debug, Clone, PartialEq)]
pub struct BalloonPicture {
    pub id: u32,
    pub centre: DVec2,
    pub radius: f64,
    pub circle: Path2,
    /// The leader, from the circle to the attachment point; none when the balloon covers
    /// that point.
    pub leader: Option<Path2>,
    /// The filled dot at the attachment point, as triangles.
    pub dot: Vec<[DVec2; 3]>,
    pub text: Note,
}

/// Where a balloon on `component` attaches in a view: the middle of the longest visible
/// line of a body of that component (or inside it), on the view's plane. Lines of equal
/// length (to a micrometre) go to the highest middle, then the leftmost.
pub fn attachment(geometry: &ViewGeometry, part: &PartData, component: &[u32]) -> Option<DVec2> {
    let mut best: Option<(f64, DVec2)> = None;
    for l in geometry.lines.iter().filter(|l| matches!(l.kind, LineKind::Visible)) {
        if !part.components.get(l.body).is_some_and(|c| c.starts_with(component)) {
            continue;
        }
        let (len, m) = (l.path.length_estimate(), middle(&l.path));
        let better = match best {
            None => true,
            Some((bl, bm)) if (len - bl).abs() <= 1e-3 => (m.y, -m.x) > (bm.y, -bm.x),
            Some((bl, _)) => len > bl,
        };
        if better {
            best = Some((len, m));
        }
    }
    best.map(|(_, m)| m)
}

/// The point halfway along a path.
fn middle(p: &Path2) -> DVec2 {
    let pts = p.points(1e-3);
    let total: f64 = pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut left = 0.5 * total;
    for w in pts.windows(2) {
        let d = w[0].distance(w[1]);
        if d >= left && d > 0.0 {
            return w[0] + (w[1] - w[0]) * (left / d);
        }
        left -= d;
    }
    pts.first().copied().unwrap_or(DVec2::ZERO)
}

/// Balloons for every BOM row that has none yet, each on the first instance of the row
/// seen in a front, top, side or isometric view, trying `first` first. Ids are left at 0
/// for [`Drawing::add_balloon`] to set.
pub fn auto_balloons(
    drawing: &Drawing,
    part: &PartData,
    geometry: &HashMap<u32, ViewGeometry>,
    first: Option<u32>,
) -> Vec<Balloon> {
    let Some(rows) = rows(drawing, part) else { return Vec::new() };
    let standard = |id: u32| drawing.view(id).is_some_and(|v| !v.role.is_derived());
    let mut views: Vec<u32> = first.filter(|id| standard(*id)).into_iter().collect();
    views.extend(drawing.views.iter().filter(|v| !v.role.is_derived() && Some(v.id) != first).map(|v| v.id));
    // A row is ballooned when any of its balloons still finds its component.
    let has = |r: &BomRow| {
        drawing.balloons.iter().any(|b| {
            row_for(rows, &b.component).is_some_and(|x| x.number == r.number)
                && geometry.get(&b.view).and_then(|g| attachment(g, part, &b.component)).is_some()
        })
    };
    let mut out = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if !ballooned(rows, i) || has(r) {
            continue;
        }
        'found: for v in &views {
            let Some(g) = geometry.get(v) else { continue };
            for inst in &r.instances {
                if attachment(g, part, inst).is_some() {
                    out.push(Balloon { id: 0, view: *v, component: inst.clone(), at: None });
                    break 'found;
                }
            }
        }
    }
    out
}

/// The side of a view's box a balloon goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

/// Draws the drawing's balloons on the views placed in `pic`. Returns the ids of those
/// that do not attach: their component is gone, hidden, not seen in the view, or not in
/// the bill of materials as shown.
pub fn draw_balloons(
    pic: &mut SheetPicture,
    drawing: &Drawing,
    part: &PartData,
    geometry: &HashMap<u32, ViewGeometry>,
) -> Vec<u32> {
    let mut missing = Vec::new();
    let Some(rows) = rows(drawing, part) else {
        return drawing.balloons.iter().map(|b| b.id).collect();
    };
    // (balloon, number, radius, attachment on the sheet, view)
    let mut found: Vec<(&Balloon, String, f64, DVec2, PlacedView)> = Vec::new();
    for b in &drawing.balloons {
        let pv = pic.views.iter().find(|v| v.id == b.view).copied();
        let at = pv
            .zip(geometry.get(&b.view))
            .and_then(|(pv, g)| attachment(g, part, &b.component).map(|a| (pv, pv.origin + a * pv.scale)));
        match (row_for(rows, &b.component), at) {
            (Some(r), Some((pv, a))) => {
                found.push((b, r.number.clone(), balloon_radius(&r.number), a, pv));
            }
            _ => missing.push(b.id),
        }
    }
    // Centres: dragged balloons where they were put, the rest round their view's box.
    let mut centres: HashMap<u32, DVec2> = HashMap::new();
    for (b, _, _, _, pv) in &found {
        if let Some([x, y]) = b.at {
            centres.insert(b.id, pv.origin + DVec2::new(x, y) * pv.scale);
        }
    }
    // By view and side: each balloon's id, radius and attachment point.
    type Group = Vec<(u32, f64, DVec2)>;
    let mut groups: HashMap<(u32, u8), Group> = HashMap::new();
    for (b, _, r, a, pv) in found.iter().filter(|f| f.0.at.is_none()) {
        let side = nearest_side(*a, pv.lo, pv.hi);
        groups.entry((pv.id, side as u8)).or_default().push((b.id, *r, *a));
    }
    let mut keys: Vec<(u32, u8)> = groups.keys().copied().collect();
    keys.sort_unstable();
    for key in keys {
        let Some(pv) = pic.views.iter().find(|v| v.id == key.0).copied() else { continue };
        let side = [Side::Top, Side::Right, Side::Bottom, Side::Left][key.1 as usize];
        let mut group = groups.remove(&key).unwrap_or_default();
        let along = |p: DVec2| if matches!(side, Side::Top | Side::Bottom) { p.x } else { p.y };
        group.sort_by(|x, y| along(x.2).total_cmp(&along(y.2)).then(x.0.cmp(&y.0)));
        let (lo, hi) = match side {
            Side::Top | Side::Bottom => (pv.lo.x, pv.hi.x),
            Side::Left | Side::Right => (pv.lo.y, pv.hi.y),
        };
        let mut prev: Option<(f64, f64)> = None;
        for (id, r, a) in group {
            let mut t = along(a).clamp(lo, hi);
            if let Some((pt, pr)) = prev {
                t = t.max(pt + pr + r + APART);
            }
            prev = Some((t, r));
            let c = match side {
                Side::Top => DVec2::new(t, pv.hi.y + CLEAR + r),
                Side::Bottom => DVec2::new(t, pv.lo.y - CLEAR - r),
                Side::Right => DVec2::new(pv.hi.x + CLEAR + r, t),
                Side::Left => DVec2::new(pv.lo.x - CLEAR - r, t),
            };
            centres.insert(id, c);
        }
    }
    for (b, number, r, a, _) in found {
        let Some(c) = centres.get(&b.id).copied() else { continue };
        let leader = (c.distance(a) > r + DOT).then(|| Path2::Line { a: c + (a - c).normalize() * r, b: a });
        let dot = (0..8)
            .map(|i| {
                let t = |k: usize| std::f64::consts::TAU * k as f64 / 8.0;
                let p = |k: usize| a + DVec2::new(t(k).cos(), t(k).sin()) * DOT;
                [a, p(i), p(i + 1)]
            })
            .collect();
        pic.balloons.push(BalloonPicture {
            id: b.id,
            centre: c,
            radius: r,
            circle: Path2::Conic { c, u: DVec2::X * r, v: DVec2::Y * r, t0: 0.0, t1: std::f64::consts::TAU },
            leader,
            dot,
            text: Note {
                pos: c - DVec2::Y * (0.5 * NUMBER_HEIGHT),
                height: NUMBER_HEIGHT,
                text: number,
                align: Align::Center,
            },
        });
    }
    missing
}

/// The side of the box `lo`..`hi` nearest `p`, the first of top, right, bottom and left on
/// a tie.
fn nearest_side(p: DVec2, lo: DVec2, hi: DVec2) -> Side {
    let d = [
        (Side::Top, hi.y - p.y),
        (Side::Right, hi.x - p.x),
        (Side::Bottom, p.y - lo.y),
        (Side::Left, p.x - lo.x),
    ];
    d.iter().fold(d[0], |best, x| if x.1 < best.1 { *x } else { best }).0
}

/// Moves a balloon by `delta` sheet millimetres in a view drawn at `scale`, from where it is
/// drawn now (`centre`, with the view's model origin at `origin`).
pub fn move_balloon(b: &mut Balloon, centre: DVec2, origin: DVec2, scale: f64, delta: DVec2) {
    let at = (centre + delta - origin) / scale;
    b.at = Some([at.x, at.y]);
}
