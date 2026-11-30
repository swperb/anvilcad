//! Sketch text: a string laid out in one of AnvilCAD's bundled fonts and turned into
//! closed profiles, so it can be extruded, cut or embossed. The behaviour is specified in
//! `docs/re/sketch-entities.md`, "Text".
//!
//! - **Outline fonts** (Source Sans 3) give each glyph's contours as exact lines and
//!   cubic Bézier spans; quadratic curves, which TrueType fonts use, are raised to cubics
//!   exactly. Letters with counters (o, a, e, B) have inner loops, which become holes.
//! - **Single-line fonts** (Hershey Sans) give strokes for an engraving tool to follow.
//!   The profile is the area a round tool of the stroke width covers as it follows them:
//!   exact lines and arcs (see [`crate::strokes`]).
//!
//! The text is placed by one sketch point, its anchor: the start of the first line's
//! baseline for left-aligned text, its middle for centred text and its end for
//! right-aligned text. The height is the height of the capital letters, as drawing
//! standards measure lettering.

use anvil_kernel::profile::{Loop2, Seg2};
use anvil_kernel::{v2, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

/// The bundled outline font.
pub const OUTLINE_FONT: &str = "Source Sans 3";
/// The bundled single-line (stroke) font, for engraving.
pub const STROKE_FONT: &str = "Hershey Sans";
/// Every font text can use, outline font first.
pub const FONTS: [&str; 2] = [OUTLINE_FONT, STROKE_FONT];

/// Distance between the baselines of successive lines, as a multiple of the height.
pub const LINE_PITCH: f64 = 1.6;
/// The width factor's limits (6 % to 1667 %, as the sources give).
pub const WIDTH_RANGE: (f64, f64) = (0.06, 16.67);
/// The spacing factor's limits (1 % to 10000 %).
pub const SPACING_RANGE: (f64, f64) = (0.01, 100.0);
/// Largest text height accepted, in millimetres.
pub const MAX_HEIGHT: f64 = 100_000.0;

static SANS_DATA: &[u8] = include_bytes!("../fonts/SourceSans3-Regular.otf");
static HERSHEY_DATA: &str = include_str!("../fonts/hershey-sans.jhf");

/// How the lines of text sit on the anchor point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    /// Lines start at the anchor.
    #[default]
    Left,
    /// Lines are centred on the anchor.
    Center,
    /// Lines end at the anchor.
    Right,
}

/// What a text entity says and how it looks. Its anchor point is held by the entity
/// ([`crate::Geom::Text`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SketchText {
    /// The text; `\n` starts a new line.
    pub text: String,
    /// The font's name, one of [`FONTS`].
    pub font: String,
    /// Capital letter height in millimetres.
    pub height: f64,
    #[serde(default)]
    pub align: TextAlign,
    /// Rotation of the text about its anchor, degrees counter-clockwise.
    #[serde(default)]
    pub angle: f64,
    /// Stretches each character's width (1 is the font's own width).
    #[serde(default = "one")]
    pub width: f64,
    /// Scales the distance from one character to the next (1 is the font's own).
    #[serde(default = "one")]
    pub spacing: f64,
    /// Mirror the text left to right about its anchor, as for moulded lettering that is
    /// read from the other side.
    #[serde(default)]
    pub mirror: bool,
    /// Width of the strokes of a single-line font: the engraving tool's diameter, in
    /// millimetres. Outline fonts ignore it.
    #[serde(default)]
    pub stroke: f64,
}

fn one() -> f64 {
    1.0
}

impl SketchText {
    /// Text in `font` with capital height `height` and the other settings at their
    /// defaults. A single-line font's stroke width starts at a tenth of the height.
    pub fn new(text: impl Into<String>, font: &str, height: f64) -> SketchText {
        SketchText {
            text: text.into(),
            font: font.to_string(),
            height,
            align: TextAlign::Left,
            angle: 0.0,
            width: 1.0,
            spacing: 1.0,
            mirror: false,
            stroke: 0.1 * height,
        }
    }

    /// The text as it is after its anchor `at` and its surroundings are moved by
    /// `place` (a move, turn, uniform scale or mirror): the angle, mirroring, height and
    /// stroke width follow, so the letters land where `place` takes them.
    pub fn placed(&self, at: Vec2, place: &dyn Fn(Vec2) -> Vec2) -> SketchText {
        let (s, c) = self.angle.to_radians().sin_cos();
        let m = if self.mirror { -1.0 } else { 1.0 };
        // Where the text's own x (reading direction) and y (up) axes go.
        let o = place(at);
        let x = place(at + v2(c * m, s * m)) - o;
        let y = place(at + v2(-s, c)) - o;
        let k = y.length();
        if !(k.is_finite() && k > 0.0) {
            return self.clone();
        }
        let angle = y.angle() - 0.5 * PI;
        let mirror = x.dot(Vec2::from_angle(angle)) < 0.0;
        let mut t = self.clone();
        t.angle = angle.to_degrees().rem_euclid(360.0);
        if (t.angle - 360.0).abs() < 1e-9 {
            t.angle = 0.0;
        }
        t.mirror = mirror;
        t.height *= k;
        t.stroke *= k;
        t
    }

    /// Whether the font is a single-line font.
    pub fn is_single_line(&self) -> bool {
        self.font == STROKE_FONT
    }

    /// Checks the settings, saying in plain words what is wrong.
    pub fn check(&self) -> Result<(), TextError> {
        if !FONTS.contains(&self.font.as_str()) {
            return Err(TextError::UnknownFont { font: self.font.clone() });
        }
        let bad = |what: &str| Err(TextError::Invalid(what.to_string()));
        if !(self.height.is_finite() && self.height > 0.0 && self.height <= MAX_HEIGHT) {
            return bad("the text height must be more than 0 mm");
        }
        if !self.angle.is_finite() {
            return bad("the text angle must be a number");
        }
        if !(self.width >= WIDTH_RANGE.0 && self.width <= WIDTH_RANGE.1) {
            return bad("the width factor must be from 6 % to 1667 %");
        }
        if !(self.spacing >= SPACING_RANGE.0 && self.spacing <= SPACING_RANGE.1) {
            return bad("the spacing must be from 1 % to 10000 %");
        }
        if self.is_single_line()
            && !(self.stroke.is_finite() && self.stroke > 0.0 && self.stroke < self.height)
        {
            return bad(
                "the stroke width of single-line text must be more than 0 and less than the text height",
            );
        }
        Ok(())
    }
}

/// Why text cannot be turned into profiles.
#[derive(Clone, Debug, PartialEq)]
pub enum TextError {
    /// The font is not one AnvilCAD has, for example a part saved by a later version.
    UnknownFont { font: String },
    /// Characters the font has no glyph for.
    MissingCharacters { font: String, chars: String },
    /// A setting is out of range; the message says which and what is allowed.
    Invalid(String),
    /// Two letters touch or overlap, so their outlines would not be separate regions.
    Overlap { a: char, b: char },
    /// The single-line outline could not be built.
    Stroke,
}

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TextError::UnknownFont { font } => write!(
                f,
                "the font “{font}” is not available in this version of AnvilCAD; edit the text and choose {} or {}",
                OUTLINE_FONT, STROKE_FONT
            ),
            TextError::MissingCharacters { font, chars } => {
                write!(f, "the font {font} has no characters for “{chars}”; remove them or choose another font")
            }
            TextError::Invalid(what) => write!(f, "{what}"),
            TextError::Overlap { a, b } => write!(
                f,
                "the letters “{a}” and “{b}” touch or overlap, so they cannot be separate outlines; increase the spacing"
            ),
            TextError::Stroke => {
                write!(f, "the single-line text could not be outlined; change the stroke width")
            }
        }
    }
}

impl std::error::Error for TextError {}

/// Text laid out at its anchor.
#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Closed loops in sketch coordinates. Outer loops and holes are not told apart
    /// here; profiles nest them by containment.
    pub loops: Vec<Loop2>,
    /// The text's box, counter-clockwise from the lower left before rotation: from the
    /// lowest descender to the capital height, across every line.
    pub corners: [Vec2; 4],
}

/// Distance from `p` to the box with these corners (in order round it): 0 inside.
pub fn distance_to_box(corners: &[Vec2; 4], p: Vec2) -> f64 {
    if anvil_kernel::profile::point_in_polygon(p, corners) {
        return 0.0;
    }
    (0..4).map(|i| point_seg(p, corners[i], corners[(i + 1) % 4])).fold(f64::INFINITY, f64::min)
}

/// Text laid out with its anchor at the origin, unrotated and unmirrored.
#[derive(Debug)]
struct Local {
    loops: Vec<Vec<Seg2>>,
    min: Vec2,
    max: Vec2,
}

/// Lays text out at anchor `at`, with every segment tagged `source`.
pub fn layout(t: &SketchText, at: Vec2, source: u32) -> Result<TextLayout, TextError> {
    t.check()?;
    let local = cached(t)?;
    let (s, c) = t.angle.to_radians().sin_cos();
    let mirror = t.mirror;
    let pt = |p: Vec2| {
        let x = if mirror { -p.x } else { p.x };
        at + v2(x * c - p.y * s, x * s + p.y * c)
    };
    let angle = t.angle.to_radians();
    let seg = |g: &Seg2| match *g {
        Seg2::Line { a, b, .. } => Seg2::Line { a: pt(a), b: pt(b), source },
        Seg2::Cubic { p, .. } => Seg2::Cubic { p: p.map(pt), source },
        Seg2::Arc { center, radius, start, sweep, .. } => {
            let (start, sweep) = if mirror { (PI - start, -sweep) } else { (start, sweep) };
            Seg2::Arc { center: pt(center), radius, start: start + angle, sweep, source }
        }
        // Layout makes no elliptic arcs.
        Seg2::Ellipse { .. } => *g,
    };
    let loops = local.loops.iter().map(|l| Loop2::new(l.iter().map(seg).collect())).collect();
    let (lo, hi) = (local.min, local.max);
    let mut corners = [lo, v2(hi.x, lo.y), hi, v2(lo.x, hi.y)].map(pt);
    if mirror {
        corners.swap(0, 1);
        corners.swap(2, 3);
    }
    Ok(TextLayout { loops, corners })
}

/// Recent layouts, keyed by everything but the anchor, angle and mirror, which are
/// applied afterwards. Drawing and picking lay the same text out many times a second.
fn cached(t: &SketchText) -> Result<Arc<Local>, TextError> {
    type Cache = Mutex<HashMap<String, Result<Arc<Local>, TextError>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let key = format!(
        "{}\u{0}{}\u{0}{:x}\u{0}{:?}\u{0}{:x}\u{0}{:x}\u{0}{:x}",
        t.font,
        t.text,
        t.height.to_bits(),
        t.align,
        t.width.to_bits(),
        t.spacing.to_bits(),
        if t.is_single_line() { t.stroke.to_bits() } else { 0 }
    );
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let made = if t.is_single_line() { stroke_layout(t) } else { outline_layout(t) }.map(Arc::new);
    if let Ok(mut c) = cache.lock() {
        if c.len() >= 256 {
            c.clear();
        }
        c.insert(key, made.clone());
    }
    made
}

/// Advances along each line and the offset that aligns it.
fn align_offset(align: TextAlign, width: f64) -> f64 {
    match align {
        TextAlign::Left => 0.0,
        TextAlign::Center => -0.5 * width,
        TextAlign::Right => -width,
    }
}

fn missing(font: &str, chars: Vec<char>) -> Result<(), TextError> {
    if chars.is_empty() {
        return Ok(());
    }
    let mut seen = String::new();
    for ch in chars {
        if !seen.contains(ch) {
            seen.push(ch);
        }
    }
    Err(TextError::MissingCharacters { font: font.to_string(), chars: seen })
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|l| l.trim_end_matches('\r'))
}

// ----------------------------------------------------------------------------------
// Outline fonts.

fn sans() -> Option<&'static ttf_parser::Face<'static>> {
    static FACE: OnceLock<Option<ttf_parser::Face<'static>>> = OnceLock::new();
    FACE.get_or_init(|| ttf_parser::Face::parse(SANS_DATA, 0).ok()).as_ref()
}

/// Collects a glyph's contours in layout coordinates: `x * sx + dx`, `y * sy`.
struct Builder {
    sx: f64,
    sy: f64,
    dx: f64,
    dy: f64,
    tiny: f64,
    loops: Vec<Vec<Seg2>>,
    cur: Vec<Seg2>,
    start: Vec2,
    last: Vec2,
}

impl Builder {
    fn pt(&self, x: f32, y: f32) -> Vec2 {
        v2(f64::from(x) * self.sx + self.dx, f64::from(y) * self.sy + self.dy)
    }
    fn flush(&mut self) {
        if !self.cur.is_empty() {
            self.loops.push(std::mem::take(&mut self.cur));
        }
    }
    fn cubic(&mut self, p1: Vec2, p2: Vec2, p3: Vec2) {
        let p0 = self.last;
        let reach = p0.distance(p1) + p1.distance(p2) + p2.distance(p3);
        if reach > self.tiny {
            self.cur.push(Seg2::Cubic { p: [p0, p1, p2, p3], source: 0 });
        }
        self.last = p3;
    }
}

impl ttf_parser::OutlineBuilder for Builder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        self.start = self.pt(x, y);
        self.last = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        if p.distance(self.last) > self.tiny {
            self.cur.push(Seg2::Line { a: self.last, b: p, source: 0 });
        }
        self.last = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        // A quadratic span is the cubic with inner points two thirds of the way to its
        // control point: an exact match.
        let (c, p) = (self.pt(x1, y1), self.pt(x, y));
        let p0 = self.last;
        self.cubic(p0 + (c - p0) * (2.0 / 3.0), p + (c - p) * (2.0 / 3.0), p);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p1, p2, p) = (self.pt(x1, y1), self.pt(x2, y2), self.pt(x, y));
        self.cubic(p1, p2, p);
    }
    fn close(&mut self) {
        if self.last.distance(self.start) > self.tiny {
            self.cur.push(Seg2::Line { a: self.last, b: self.start, source: 0 });
        }
        self.last = self.start;
        self.flush();
    }
}

/// Capital height in font units: the top of "H", which is what someone measuring the
/// lettering measures, or the OS/2 table's value if the font has no "H".
fn cap_height(face: &ttf_parser::Face) -> Option<f64> {
    let measured = face
        .glyph_index('H')
        .and_then(|h| face.glyph_bounding_box(h))
        .map(|b| f64::from(b.y_max))
        .filter(|h| *h > 0.0);
    measured.or_else(|| face.capital_height().filter(|h| *h > 0).map(f64::from))
}

fn outline_layout(t: &SketchText) -> Result<Local, TextError> {
    let face = sans().ok_or(TextError::UnknownFont { font: t.font.clone() })?;
    let cap = cap_height(face).ok_or(TextError::UnknownFont { font: t.font.clone() })?;
    let s = t.height / cap;
    let tiny = 1e-9 * t.height;
    let space = face.glyph_index(' ').and_then(|g| face.glyph_hor_advance(g)).map_or(0.25 * cap, f64::from);
    // Each glyph's contours, for the overlap check, with its character.
    let mut glyphs: Vec<(char, Vec<Vec<Seg2>>)> = Vec::new();
    let mut lost = Vec::new();
    let (mut min, mut max) = (v2(f64::MAX, f64::MAX), v2(f64::MIN, f64::MIN));
    let descender = f64::from(face.descender()) * s;
    for (row, line) in lines(&t.text).enumerate() {
        let y = -(row as f64) * LINE_PITCH * t.height;
        // First the advances, to find the line's length for alignment.
        let mut items: Vec<(char, Option<ttf_parser::GlyphId>, f64)> = Vec::new();
        for ch in line.chars() {
            let (gid, adv) = match ch {
                '\t' => (None, 4.0 * space),
                c if c.is_whitespace() => (None, space),
                c => match face.glyph_index(c) {
                    Some(g) => (Some(g), face.glyph_hor_advance(g).map_or(0.0, f64::from)),
                    None => {
                        lost.push(c);
                        continue;
                    }
                },
            };
            items.push((ch, gid, adv * s * t.width * t.spacing));
        }
        let length: f64 = items.iter().map(|i| i.2).sum();
        let mut pen = align_offset(t.align, length);
        min = v2(min.x.min(pen), min.y.min(y + descender));
        max = v2(max.x.max(pen + length), max.y.max(y + t.height));
        for (ch, gid, adv) in items {
            if let Some(g) = gid {
                let mut b = Builder {
                    sx: s * t.width,
                    sy: s,
                    dx: pen,
                    dy: y,
                    tiny,
                    loops: Vec::new(),
                    cur: Vec::new(),
                    start: Vec2::ZERO,
                    last: Vec2::ZERO,
                };
                if face.outline_glyph(g, &mut b).is_some() {
                    b.flush();
                    if !b.loops.is_empty() {
                        glyphs.push((ch, b.loops));
                    }
                }
            }
            pen += adv;
        }
    }
    missing(&t.font, lost)?;
    check_overlaps(&glyphs, t.height)?;
    for (_, loops) in &glyphs {
        for p in loops.iter().flatten().flat_map(seg_points) {
            min = v2(min.x.min(p.x), min.y.min(p.y));
            max = v2(max.x.max(p.x), max.y.max(p.y));
        }
    }
    let loops = glyphs.into_iter().flat_map(|(_, l)| l).collect();
    Ok(Local { loops, min, max })
}

fn seg_points(s: &Seg2) -> Vec<Vec2> {
    match *s {
        Seg2::Line { a, b, .. } => vec![a, b],
        Seg2::Cubic { p, .. } => p.to_vec(),
        Seg2::Arc { center, radius, .. } => vec![center - v2(radius, radius), center + v2(radius, radius)],
        Seg2::Ellipse { center, a, b, .. } => {
            let r = a.max(b);
            vec![center - v2(r, r), center + v2(r, r)]
        }
    }
}

/// Fails if letters touch or overlap: their outlines would then not be separate
/// regions. Gaps narrower than a five-hundredth of the height count as touching.
fn check_overlaps(glyphs: &[(char, Vec<Vec<Seg2>>)], height: f64) -> Result<(), TextError> {
    let tol = 5e-4 * height;
    let near = 2e-3 * height;
    let polys: Vec<Vec<Vec<Vec2>>> = glyphs
        .iter()
        .map(|(_, loops)| loops.iter().map(|l| Loop2::new(l.clone()).polyline(tol)).collect())
        .collect();
    let boxes: Vec<(Vec2, Vec2)> = polys
        .iter()
        .map(|g| {
            g.iter().flatten().fold((v2(f64::MAX, f64::MAX), v2(f64::MIN, f64::MIN)), |(lo, hi), p| {
                (v2(lo.x.min(p.x), lo.y.min(p.y)), v2(hi.x.max(p.x), hi.y.max(p.y)))
            })
        })
        .collect();
    for i in 0..glyphs.len() {
        for j in i + 1..glyphs.len() {
            let (a, b) = (boxes[i], boxes[j]);
            if a.0.x > b.1.x + near || b.0.x > a.1.x + near || a.0.y > b.1.y + near || b.0.y > a.1.y + near {
                continue;
            }
            if polys_near(&polys[i], &polys[j], near) {
                return Err(TextError::Overlap { a: glyphs[i].0, b: glyphs[j].0 });
            }
        }
    }
    Ok(())
}

fn polys_near(a: &[Vec<Vec2>], b: &[Vec<Vec2>], near: f64) -> bool {
    let edges = |g: &[Vec<Vec2>]| -> Vec<(Vec2, Vec2)> {
        g.iter().flat_map(|p| (0..p.len()).map(move |k| (p[k], p[(k + 1) % p.len()]))).collect()
    };
    let (ea, eb) = (edges(a), edges(b));
    // One glyph inside the other also overlaps.
    if let (Some(pa), Some(pb)) = (a.first().and_then(|l| l.first()), b.first().and_then(|l| l.first())) {
        let inside = |p: Vec2, g: &[Vec<Vec2>]| {
            g.iter().filter(|l| anvil_kernel::profile::point_in_polygon(p, l)).count() % 2 == 1
        };
        if inside(*pa, b) || inside(*pb, a) {
            return true;
        }
    }
    ea.iter().any(|&(p, q)| eb.iter().any(|&(r, s)| seg_distance(p, q, r, s) < near))
}

fn seg_distance(p: Vec2, q: Vec2, r: Vec2, s: Vec2) -> f64 {
    let d1 = (q - p).cross(r - p);
    let d2 = (q - p).cross(s - p);
    let d3 = (s - r).cross(p - r);
    let d4 = (s - r).cross(q - r);
    if ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0)) {
        return 0.0;
    }
    point_seg(p, r, s).min(point_seg(q, r, s)).min(point_seg(r, p, q)).min(point_seg(s, p, q))
}

fn point_seg(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let d = b - a;
    let l2 = d.dot(d);
    let t = if l2 > 0.0 { ((p - a).dot(d) / l2).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(a + d * t)
}

// ----------------------------------------------------------------------------------
// Single-line fonts.

/// One Hershey glyph: its left and right edges and its strokes, in font units with y
/// growing downwards.
#[derive(Debug, Default)]
struct HGlyph {
    left: i32,
    right: i32,
    strokes: Vec<Vec<(i32, i32)>>,
}

/// The Hershey font: printable ASCII, one glyph per line in character order from the
/// space. Lines that do not parse leave their character without a glyph.
fn hershey() -> &'static [Option<HGlyph>] {
    static FONT: OnceLock<Vec<Option<HGlyph>>> = OnceLock::new();
    FONT.get_or_init(|| HERSHEY_DATA.lines().filter(|l| !l.trim().is_empty()).map(parse_hershey).collect())
}

/// Parses one line of a `.jhf` file: a five-column number, a three-column count of
/// coordinate pairs (the first being the left and right edges), then the pairs, each
/// coordinate a letter counted from "R", with " R" lifting the pen.
fn parse_hershey(line: &str) -> Option<HGlyph> {
    let b = line.as_bytes();
    let count: usize = line.get(5..8)?.trim().parse().ok()?;
    let pairs = b.get(8..8 + 2 * count)?;
    let val = |c: u8| i32::from(c) - i32::from(b'R');
    let mut g = HGlyph { left: val(pairs[0]), right: val(pairs[1]), strokes: Vec::new() };
    let mut cur = Vec::new();
    for p in pairs[2..].chunks_exact(2) {
        if p == b" R" {
            if !cur.is_empty() {
                g.strokes.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push((val(p[0]), val(p[1])));
        }
    }
    if !cur.is_empty() {
        g.strokes.push(cur);
    }
    Some(g)
}

fn hershey_glyph(ch: char) -> Option<&'static HGlyph> {
    let i = (ch as u32).checked_sub(32)? as usize;
    hershey().get(i)?.as_ref()
}

fn stroke_layout(t: &SketchText) -> Result<Local, TextError> {
    let font_err = || TextError::UnknownFont { font: t.font.clone() };
    // The capital height and baseline from "H".
    let h = hershey_glyph('H').ok_or_else(font_err)?;
    let ys = h.strokes.iter().flatten().map(|p| p.1);
    let (top, base) = (ys.clone().min().ok_or_else(font_err)?, ys.max().ok_or_else(font_err)?);
    let s = t.height / f64::from(base - top);
    let r = 0.5 * t.stroke;
    let mut strokes: Vec<Vec<Vec2>> = Vec::new();
    let mut lost = Vec::new();
    let (mut min, mut max) = (v2(f64::MAX, f64::MAX), v2(f64::MIN, f64::MIN));
    for (row, line) in lines(&t.text).enumerate() {
        let y0 = -(row as f64) * LINE_PITCH * t.height;
        let mut items: Vec<(&HGlyph, f64)> = Vec::new();
        for ch in line.chars() {
            let (ch, n) = if ch == '\t' { (' ', 4) } else { (ch, 1) };
            match hershey_glyph(ch) {
                Some(g) => {
                    for _ in 0..n {
                        items.push((g, f64::from(g.right - g.left) * s * t.width * t.spacing));
                    }
                }
                None => lost.push(ch),
            }
        }
        let length: f64 = items.iter().map(|i| i.1).sum();
        let mut pen = align_offset(t.align, length);
        min = v2(min.x.min(pen), min.y.min(y0 - 0.5 * t.height));
        max = v2(max.x.max(pen + length), max.y.max(y0 + t.height));
        for (g, adv) in items {
            for st in &g.strokes {
                strokes.push(
                    st.iter()
                        .map(|&(x, y)| {
                            v2(pen + f64::from(x - g.left) * s * t.width, y0 + f64::from(base - y) * s)
                        })
                        .collect(),
                );
            }
            pen += adv;
        }
    }
    missing(&t.font, lost)?;
    let loops = crate::strokes::outline(&strokes, r, 0).ok_or(TextError::Stroke)?;
    for p in loops.iter().flatten().flat_map(seg_points) {
        min = v2(min.x.min(p.x), min.y.min(p.y));
        max = v2(max.x.max(p.x), max.y.max(p.y));
    }
    Ok(Local { loops, min, max })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::profile::Profile;

    fn net_area(loops: &[Loop2]) -> f64 {
        // Outer loops and holes alternate by nesting; with letters that are apart,
        // the area of each glyph is |outer| - |holes|, which the even-odd sum of the
        // signed areas gives once every loop is oriented by its depth.
        let polys: Vec<Vec<Vec2>> = loops.iter().map(|l| l.polyline(1e-4)).collect();
        loops
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let p = polys[i][0];
                let depth = polys
                    .iter()
                    .enumerate()
                    .filter(|(j, q)| *j != i && anvil_kernel::profile::point_in_polygon(p, q))
                    .count();
                let a = l.signed_area().abs();
                if depth % 2 == 0 {
                    a
                } else {
                    -a
                }
            })
            .sum()
    }

    #[test]
    fn source_sans_loads_and_has_its_cap_height() {
        let face = sans().expect("bundled font parses");
        assert_eq!(cap_height(face), Some(656.0));
        assert_eq!(face.units_per_em(), 1000);
    }

    #[test]
    fn capital_h_is_the_given_height() {
        let t = SketchText::new("H", OUTLINE_FONT, 10.0);
        let l = layout(&t, Vec2::ZERO, 0).expect("layout");
        let ys: Vec<f64> = l.loops.iter().flat_map(|l| l.polyline(1e-3)).map(|p| p.y).collect();
        let (lo, hi) = ys.iter().fold((f64::MAX, f64::MIN), |(a, b), &y| (a.min(y), b.max(y)));
        assert!(lo.abs() < 1e-9, "{lo}");
        assert!((hi - 10.0).abs() < 1e-9, "{hi}");
    }

    #[test]
    fn letters_with_counters_have_holes() {
        for (ch, loops) in [('o', 2), ('a', 2), ('e', 2), ('B', 3), ('8', 3), ('l', 1)] {
            let t = SketchText::new(ch.to_string(), OUTLINE_FONT, 10.0);
            let l = layout(&t, Vec2::ZERO, 0).expect("layout");
            assert_eq!(l.loops.len(), loops, "{ch}");
            for lp in &l.loops {
                assert!(lp.is_closed(1e-9), "{ch}");
            }
        }
    }

    #[test]
    fn printable_ascii_glyphs_are_clean_loops() {
        // Every glyph's own loops must not cross, or its profile would be bad.
        for ch in '!'..='~' {
            for font in FONTS {
                let t = SketchText::new(ch.to_string(), font, 10.0);
                let l = layout(&t, Vec2::ZERO, 0).unwrap_or_else(|e| panic!("{ch} in {font}: {e}"));
                let polys: Vec<Vec<Vec2>> = l.loops.iter().map(|l| l.polyline(1e-3)).collect();
                let edges = |p: &Vec<Vec2>| -> Vec<(Vec2, Vec2)> {
                    (0..p.len()).map(|k| (p[k], p[(k + 1) % p.len()])).collect()
                };
                for (i, a) in polys.iter().enumerate() {
                    for b in polys.iter().skip(i + 1) {
                        let (ea, eb) = (edges(a), edges(b));
                        let touch =
                            ea.iter().any(|e| eb.iter().any(|f| seg_distance(e.0, e.1, f.0, f.1) < 1e-6));
                        assert!(!touch, "{ch} in {font}: two loops meet");
                    }
                }
            }
        }
    }

    #[test]
    fn source_sans_covers_latin_greek_and_cyrillic() {
        let t = SketchText::new("Ä é ß Ω λ Ж я", OUTLINE_FONT, 5.0);
        assert!(layout(&t, Vec2::ZERO, 0).is_ok());
    }

    #[test]
    fn unknown_font_is_a_plain_error() {
        let t = SketchText::new("Hi", "Comic Sans", 5.0);
        let e = layout(&t, Vec2::ZERO, 0).expect_err("unknown font");
        assert_eq!(e, TextError::UnknownFont { font: "Comic Sans".into() });
        assert!(e.to_string().contains("not available"), "{e}");
    }

    #[test]
    fn missing_characters_are_named() {
        let t = SketchText::new("A€B€", STROKE_FONT, 5.0);
        let e = layout(&t, Vec2::ZERO, 0).expect_err("no euro sign");
        assert_eq!(e, TextError::MissingCharacters { font: STROKE_FONT.into(), chars: "€".into() });
    }

    #[test]
    fn tight_spacing_reports_touching_letters() {
        let mut t = SketchText::new("AV", OUTLINE_FONT, 10.0);
        assert!(layout(&t, Vec2::ZERO, 0).is_ok());
        t.spacing = 0.5;
        let e = layout(&t, Vec2::ZERO, 0).expect_err("letters overlap");
        assert_eq!(e, TextError::Overlap { a: 'A', b: 'V' });
    }

    #[test]
    fn alignment_and_rotation_place_the_box() {
        let mut t = SketchText::new("ABC", OUTLINE_FONT, 10.0);
        let left = layout(&t, Vec2::ZERO, 0).expect("layout").corners;
        t.align = TextAlign::Right;
        let right = layout(&t, Vec2::ZERO, 0).expect("layout").corners;
        assert!((left[0].x - 0.0).abs() < 1e-9 && left[1].x > 10.0);
        assert!((right[1].x - 0.0).abs() < 1e-9 && (right[0].x + left[1].x).abs() < 1e-9);
        t.align = TextAlign::Left;
        t.angle = 90.0;
        let up = layout(&t, v2(5.0, 5.0), 0).expect("layout").corners;
        // Turned a quarter turn: the baseline runs up the y axis from the anchor.
        assert!((up[0].x - (5.0 - left[0].y)).abs() < 1e-9 && (up[1].y - (5.0 + left[1].x)).abs() < 1e-9);
    }

    #[test]
    fn mirrored_text_has_the_same_area() {
        let mut t = SketchText::new("Rg", OUTLINE_FONT, 8.0);
        let a = net_area(&layout(&t, Vec2::ZERO, 0).expect("layout").loops);
        t.mirror = true;
        let l = layout(&t, Vec2::ZERO, 0).expect("layout");
        assert!((net_area(&l.loops) - a).abs() < 1e-6 * a);
        assert!(l.corners.iter().all(|c| c.x <= 1e-9));
    }

    #[test]
    fn single_line_o_is_a_ring() {
        let t = SketchText::new("o", STROKE_FONT, 10.0);
        let l = layout(&t, Vec2::ZERO, 0).expect("layout");
        assert_eq!(l.loops.len(), 2);
        // Only lines and arcs: exact.
        assert!(l
            .loops
            .iter()
            .flat_map(|l| &l.segs)
            .all(|s| matches!(s, Seg2::Line { .. } | Seg2::Arc { .. })));
        let profile = Profile::new(l.loops[0].clone(), vec![l.loops[1].clone()]);
        assert!(profile.area() > 0.0);
    }

    #[test]
    fn single_line_text_touching_merges() {
        // Narrow spacing makes the strokes of neighbouring letters overlap; single-line
        // text merges them rather than failing.
        let mut t = SketchText::new("HI", STROKE_FONT, 10.0);
        t.spacing = 0.4;
        t.stroke = 2.0;
        let l = layout(&t, Vec2::ZERO, 0).expect("layout");
        assert_eq!(l.loops.len(), 1);
    }
}
