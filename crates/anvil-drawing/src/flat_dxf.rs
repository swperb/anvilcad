//! DXF output of a sheet-metal flat pattern, for laser and punch programming (issue #92;
//! `docs/re/sheet-metal.md`, "DXF and bend table").
//!
//! R12 ASCII DXF like the drawing exporter, one unit per millimetre, seen from the flat
//! pattern's fixed side. The outline and holes are exact `LINE`, `ARC` and `CIRCLE`
//! entities on layer `OUTLINE`; ellipses and splines from a base flange's sketch are
//! `POLYLINE`s. Each bend line is a `LINE` on `BEND_UP` or `BEND_DOWN`, dashed.

use crate::dxf::{Out, begin, polyline};
use anvil_model::flat_pattern::{FlatCurve, FlatPattern};

/// The outline's layer.
pub const OUTLINE: &str = "OUTLINE";
/// The layer of bends that lift the sheet towards the viewer.
pub const BEND_UP: &str = "BEND_UP";
/// The layer of bends that turn it away.
pub const BEND_DOWN: &str = "BEND_DOWN";

/// The flat pattern as R12 ASCII DXF.
pub fn write_flat_pattern_dxf(fp: &FlatPattern) -> String {
    let mut o = Out(String::new());
    let layers = [(OUTLINE, "CONTINUOUS"), (BEND_UP, "DASHED"), (BEND_DOWN, "DASHED")];
    let (min, max) =
        if fp.min.is_finite() && fp.max.is_finite() { (fp.min, fp.max) } else { Default::default() };
    begin(&mut o, min, max, &layers);
    o.pair(0, "SECTION");
    o.pair(2, "ENTITIES");
    for c in &fp.outline {
        match c {
            FlatCurve::Line { a, b } => {
                o.start("LINE", OUTLINE);
                o.point(10, *a);
                o.point(11, *b);
            }
            FlatCurve::Arc { center, radius, start, sweep } => {
                o.start("ARC", OUTLINE);
                o.point(10, *center);
                o.f(40, *radius);
                o.f(50, start.to_degrees().rem_euclid(360.0));
                o.f(51, (start + sweep).to_degrees().rem_euclid(360.0));
            }
            FlatCurve::Circle { center, radius } => {
                o.start("CIRCLE", OUTLINE);
                o.point(10, *center);
                o.f(40, *radius);
            }
            FlatCurve::Polyline(pts) => polyline(&mut o, OUTLINE, pts),
        }
    }
    for b in &fp.bends {
        o.start("LINE", if b.up { BEND_UP } else { BEND_DOWN });
        o.point(10, b.a);
        o.point(11, b.b);
    }
    o.pair(0, "ENDSEC");
    o.pair(0, "EOF");
    o.0
}
