//! The Base Flange, Flange and Hem panels (issue #91), and the part's sheet-metal
//! parameters, which the Base Flange panel edits. The behaviour is specified in
//! `docs/re/sheet-metal.md`.

use super::dim_edit;
use crate::sketcher::format_num;
use anvil_model::sheet_metal::{
    BaseFlangeFeature, FlangeFeature, FlangePosition, HemFeature, HemKind, HemPosition, LengthFrom, Sheet,
    SheetMetal,
};
use anvil_model::Dim;
use eframe::egui;
use std::collections::{BTreeMap, HashMap};

type Bufs = HashMap<&'static str, String>;
type Vars = BTreeMap<String, f64>;

/// What the panels show about the part's sheet: its values when they work out, and the
/// material's smallest bend radius at that thickness.
pub(super) struct SheetInfo {
    pub sheet: Option<Sheet>,
    pub min_radius: Option<(f64, String)>,
}

fn mm(x: f64) -> String {
    format!("{} mm", format_num(x))
}

/// One line on the sheet the feature is bent from.
fn sheet_line(ui: &mut egui::Ui, info: &SheetInfo) {
    if let Some(s) = info.sheet {
        ui.weak(format!("Sheet {} thick, bend radius {}.", mm(s.thickness), mm(s.bend_radius)));
    }
}

/// A combo box over `all`, labelled by `label`. Returns true when the choice changed.
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut T,
    all: &[T],
    label: impl Fn(T) -> &'static str,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_label(name).selected_text(label(*value)).show_ui(ui, |ui| {
        for &x in all {
            changed |= ui.selectable_value(value, x, label(x)).changed();
        }
    });
    changed
}

/// "Use the part's bend radius", or a radius of the feature's own.
fn radius_choice(
    ui: &mut egui::Ui,
    radius: &mut Option<Dim>,
    info: &SheetInfo,
    bufs: &mut Bufs,
    vars: &Vars,
) -> bool {
    let mut changed = false;
    let mut own = radius.is_some();
    if ui.checkbox(&mut own, "Own bend radius").on_hover_text("Off: use the part's bend radius").changed() {
        *radius = own.then(|| Dim::Value(info.sheet.map_or(2.0, |s| s.bend_radius)));
        bufs.remove("radius");
        changed = true;
    }
    if let Some(r) = radius {
        changed |= dim_edit(ui, "Bend radius (mm)", r, bufs, "radius", vars);
    }
    changed
}

/// The picked edge, and how to pick or clear it.
fn edge_line(ui: &mut egui::Ui, edge: &mut Option<anvil_kernel::EdgeRef>) -> bool {
    match edge {
        Some(_) => {
            ui.label("Edge: picked.");
            ui.weak("Click another edge to move it there.");
            if ui.button("Clear edge").clicked() {
                *edge = None;
                return true;
            }
        }
        None => {
            ui.label("Edge: none.");
            ui.weak("Click a straight edge along the end of the sheet.");
        }
    }
    false
}

/// The Base Flange panel, with the part's sheet-metal parameters. `open` is whether its
/// sketch is open lines (which take a depth) rather than closed outlines.
pub(super) fn base_flange_panel(
    ui: &mut egui::Ui,
    bf: &mut BaseFlangeFeature,
    params: &mut Option<SheetMetal>,
    open: bool,
    info: &SheetInfo,
    bufs: &mut Bufs,
    vars: &Vars,
) -> bool {
    let mut changed = false;
    if open {
        changed |= dim_edit(ui, "Depth (mm)", &mut bf.depth, bufs, "depth", vars);
        changed |= ui.checkbox(&mut bf.mid_plane, "Mid plane").changed();
        if !bf.mid_plane {
            changed |= ui.checkbox(&mut bf.reverse, "Reverse direction").changed();
        }
        changed |= ui
            .checkbox(&mut bf.flip_side, "Thicken to the right")
            .on_hover_text("Off: the sheet lies to the left of the profile, walked from its first end")
            .changed();
    } else {
        changed |= ui
            .checkbox(&mut bf.flip_side, "Thicken below the sketch")
            .on_hover_text("Off: the plate lies on the side the sketch plane faces")
            .changed();
    }
    ui.add_space(6.0);
    ui.strong("Sheet metal (whole part)");
    let p = params.get_or_insert_with(SheetMetal::default);
    changed |= dim_edit(ui, "Thickness (mm)", &mut p.thickness, bufs, "sm_thickness", vars);
    changed |= dim_edit(ui, "Bend radius (mm)", &mut p.bend_radius, bufs, "sm_radius", vars);
    changed |= dim_edit(ui, "K-factor", &mut p.k_factor, bufs, "sm_k", vars);
    if let Some(s) = info.sheet {
        ui.weak(format!(
            "A 90° bend takes {} of flat sheet (bend allowance).",
            mm(s.bend_allowance(s.bend_radius, std::f64::consts::FRAC_PI_2))
        ));
    }
    if let Some((min, name)) = &info.min_radius {
        ui.weak(format!("{name} bends no tighter than {} at this thickness.", mm(*min)));
    }
    changed
}

pub(super) fn flange_panel(
    ui: &mut egui::Ui,
    fl: &mut FlangeFeature,
    info: &SheetInfo,
    bufs: &mut Bufs,
    vars: &Vars,
) -> bool {
    let mut changed = edge_line(ui, &mut fl.edge);
    changed |= dim_edit(ui, "Length (mm)", &mut fl.length, bufs, "length", vars);
    changed |= choice(ui, "Length from", &mut fl.length_from, &LengthFrom::ALL, LengthFrom::label);
    changed |= dim_edit(ui, "Angle (deg)", &mut fl.angle, bufs, "angle", vars);
    changed |= choice(ui, "Position", &mut fl.position, &FlangePosition::ALL, FlangePosition::label);
    changed |= ui
        .checkbox(&mut fl.reverse, "Reverse direction")
        .on_hover_text("Bend towards the sheet's other face")
        .changed();
    changed |= radius_choice(ui, &mut fl.radius, info, bufs, vars);
    sheet_line(ui, info);
    changed
}

pub(super) fn hem_panel(
    ui: &mut egui::Ui,
    hm: &mut HemFeature,
    info: &SheetInfo,
    bufs: &mut Bufs,
    vars: &Vars,
) -> bool {
    let mut changed = edge_line(ui, &mut hm.edge);
    changed |= choice(ui, "Type", &mut hm.kind, &HemKind::ALL, HemKind::label);
    changed |= choice(ui, "Position", &mut hm.position, &HemPosition::ALL, HemPosition::label);
    changed |= ui
        .checkbox(&mut hm.reverse, "Reverse direction")
        .on_hover_text("Fold over the sheet's other face")
        .changed();
    if hm.kind.has_length() {
        changed |= dim_edit(ui, "Length (mm)", &mut hm.length, bufs, "length", vars);
    }
    if hm.kind == HemKind::Open {
        changed |= dim_edit(ui, "Gap (mm)", &mut hm.gap, bufs, "gap", vars);
    }
    if !hm.kind.has_length() {
        changed |= dim_edit(ui, "Angle (deg)", &mut hm.angle, bufs, "angle", vars);
        changed |= radius_choice(ui, &mut hm.radius, info, bufs, vars);
    }
    sheet_line(ui, info);
    changed
}
