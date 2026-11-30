//! The Variable size part of the Fillet and Chamfer dialogs (issue #144): sizes set at the
//! vertices of the selected edges and at points along them, listed edge by edge, and
//! marked in the graphics area. The behaviour is specified in
//! `docs/re/variable-size-blends.md`.

use crate::sketcher;
use crate::theme::Palette;
use anvil_kernel::{EdgeRef, ModelEdge, Vec3};
use anvil_model::variable_size::{self as vs, SizeStation, VariableSize, DEFAULT_POINTS};
use anvil_model::Dim;
use eframe::egui::{self, Color32, Stroke};
use std::collections::BTreeMap;

/// The dialog's own state for the list: the text in each row's fields (kept while it is
/// being typed, even when it is not a valid entry yet), and the row under the pointer.
#[derive(Default)]
pub(super) struct VariableUi {
    /// The feature and the number of stations the fields were filled for.
    key: Option<(u32, usize)>,
    sizes: Vec<String>,
    percents: Vec<String>,
    /// What is wrong with each row's entry, shown under it.
    problems: Vec<Option<String>>,
    /// The row under the pointer, marked larger in the graphics area.
    pub(super) hovered: Option<usize>,
    /// Why variable size could not be laid out on the selected edges.
    problem: Option<String>,
}

impl VariableUi {
    fn fill(&mut self, id: u32, stations: &[SizeStation]) {
        if self.key == Some((id, stations.len())) {
            return;
        }
        self.key = Some((id, stations.len()));
        self.sizes = stations.iter().map(|s| s.size.as_ref().map(Dim::text).unwrap_or_default()).collect();
        self.percents = stations.iter().map(|s| sketcher::format_num(s.percent)).collect();
        self.problems = vec![None; stations.len()];
    }
}

/// The station list, or a message saying why it cannot be shown. `size` is the feature's
/// own size, given to new vertices and by Set all; `word` names it ("radius" or
/// "distance"). `edges` are the pick body's model edges. Returns whether the feature
/// changed.
#[allow(clippy::too_many_arguments)]
pub(super) fn editor(
    ui: &mut egui::Ui,
    st: &mut VariableUi,
    id: u32,
    var: &mut Option<VariableSize>,
    picked: &[EdgeRef],
    size: &Dim,
    word: &str,
    body: Option<(&anvil_kernel::Solid, &[ModelEdge])>,
    vars: &BTreeMap<String, f64>,
) -> bool {
    let mut changed = false;
    st.hovered = None;
    let mut on = var.is_some();
    let toggle = ui
        .checkbox(&mut on, "Variable size")
        .on_hover_text(format!("Set the {word} at each vertex of the edges, and at points along them"));
    if toggle.changed() {
        if on {
            match body.map(|(b, _)| vs::lay_out(b, picked, &[], size, DEFAULT_POINTS)) {
                Some(Ok(stations)) => {
                    *var = Some(VariableSize { stations, smooth: false });
                    st.problem = None;
                    changed = true;
                }
                Some(Err(e)) => st.problem = Some(sentence(&e)),
                None => st.problem = Some("The part before this feature is not built yet.".into()),
            }
        } else {
            *var = None;
            st.problem = None;
            changed = true;
        }
    }
    if let Some(p) = &st.problem {
        error_text(ui, p);
    }
    let Some(v) = var else { return changed };
    let Some((solid, model_edges)) = body else { return changed };

    // Edges added or removed since the list was laid out.
    let listed: Vec<EdgeRef> = {
        let mut l: Vec<EdgeRef> = v.stations.iter().map(|s| s.edge).collect();
        l.dedup();
        l
    };
    let mut want = picked.to_vec();
    want.sort();
    let mut have = listed.clone();
    have.sort();
    have.dedup();
    if want != have {
        match vs::lay_out(solid, picked, &v.stations, size, DEFAULT_POINTS) {
            Ok(stations) => {
                v.stations = stations;
                st.problem = None;
                changed = true;
            }
            Err(e) => {
                st.problem = Some(sentence(&e));
                error_text(ui, &sentence(&e));
                return changed;
            }
        }
    }

    changed |= ui
        .checkbox(&mut v.smooth, "Smooth transition")
        .on_hover_text(format!(
            "Change the {word} smoothly through the vertices and points, rather than in straight steps between them"
        ))
        .changed();
    let first_points = picked
        .first()
        .map_or(DEFAULT_POINTS, |e| v.stations.iter().filter(|s| s.edge == *e && !s.is_vertex()).count());
    let mut points = first_points;
    ui.horizontal(|ui| {
        ui.label("Points per edge");
        ui.add(egui::DragValue::new(&mut points).range(0..=9)).on_hover_text(
            "Points along each edge, spread evenly between its vertices; changing it clears their sizes",
        );
    });
    if points != first_points {
        for e in picked {
            if let Ok(ends) = vs::edge_ends_in(model_edges, *e) {
                vs::set_points(&mut v.stations, *e, ends.ends[0].0, points);
            }
        }
        st.key = None;
        changed = true;
    }
    if ui.button("Set all").on_hover_text(format!("Give every vertex and point the {word} above")).clicked() {
        for s in &mut v.stations {
            s.size = Some(size.clone());
        }
        st.key = None;
        changed = true;
    }
    st.fill(id, &v.stations);

    for (n, e) in picked.iter().enumerate() {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(format!("Edge {}", n + 1)).strong());
        let rows: Vec<usize> = (0..v.stations.len()).filter(|k| v.stations[*k].edge == *e).collect();
        let mut vertex = 0;
        for &k in &rows {
            // Fixed columns, so the rows line up and an error under one does not move the
            // others: the name, the place along the edge, the size.
            let cell = |ui: &mut egui::Ui,
                        width: f32,
                        add: &mut dyn FnMut(&mut egui::Ui) -> Option<egui::Response>| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, ui.spacing().interact_size.y),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(width);
                        add(ui)
                    },
                )
                .inner
            };
            let mut hot = false;
            ui.horizontal(|ui| {
                let is_vertex = v.stations[k].is_vertex();
                let name = if is_vertex {
                    vertex += 1;
                    format!("Vertex {vertex}")
                } else {
                    "Point".to_string()
                };
                let r = cell(ui, 54.0, &mut |ui| Some(ui.label(name.as_str())));
                hot |= r.is_some_and(|r| r.hovered());
                let r = cell(ui, 72.0, &mut |ui| {
                    if is_vertex {
                        return None;
                    }
                    let r = ui.add(egui::TextEdit::singleline(&mut st.percents[k]).desired_width(40.0));
                    ui.label("%");
                    Some(r)
                });
                if let Some(r) = r {
                    hot |= r.hovered() || r.has_focus();
                    if r.changed() {
                        changed |= enter_percent(st, &mut v.stations, k, vars);
                    }
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut st.sizes[k])
                        .desired_width(56.0)
                        .hint_text(if is_vertex { "" } else { "follows" }),
                );
                ui.label("mm");
                hot |= r.hovered() || r.has_focus();
                if r.changed() {
                    changed |= enter_size(st, &mut v.stations, k, vars);
                }
            });
            if hot {
                st.hovered = Some(k);
            }
            if let Some(p) = st.problems.get(k).cloned().flatten() {
                error_text(ui, &p);
            }
        }
    }
    ui.weak("A point left blank follows the sizes either side of it.");
    changed
}

/// Takes the size typed in row `k` when it is a valid entry, or notes what is wrong.
fn enter_size(
    st: &mut VariableUi,
    stations: &mut [SizeStation],
    k: usize,
    vars: &BTreeMap<String, f64>,
) -> bool {
    let text = st.sizes[k].trim().to_string();
    let (dim, value) = if text.is_empty() {
        (None, None)
    } else {
        let d = Dim::parse(&text);
        match d.eval(vars) {
            Ok(v) => (Some(d), Some(v)),
            Err(e) => {
                st.problems[k] = Some(format!("The size cannot be worked out: {e}."));
                return false;
            }
        }
    };
    let mut trial = stations.to_vec();
    trial[k].size = dim.clone();
    st.problems[k] = vs::entry_problem(&trial, k, value);
    if st.problems[k].is_some() {
        return false;
    }
    stations[k].size = dim;
    true
}

/// Takes the percentage typed in row `k` when it is a valid entry, or notes what is wrong.
fn enter_percent(
    st: &mut VariableUi,
    stations: &mut [SizeStation],
    k: usize,
    vars: &BTreeMap<String, f64>,
) -> bool {
    let Ok(p) = st.percents[k].trim().trim_end_matches('%').trim().parse::<f64>() else {
        st.problems[k] = Some("Type the point's place along the edge as a percentage, such as 50.".into());
        return false;
    };
    let mut trial = stations.to_vec();
    trial[k].percent = p;
    let size = trial[k].size.as_ref().and_then(|d| d.eval(vars).ok());
    st.problems[k] = vs::entry_problem(&trial, k, size);
    if st.problems[k].is_some() {
        return false;
    }
    stations[k].percent = p;
    true
}

fn error_text(ui: &mut egui::Ui, text: &str) {
    let ctx = ui.ctx().clone();
    let colour = Palette::for_ctx(&ctx, ctx.style().visuals.dark_mode).error;
    ui.colored_label(colour, text);
}

/// A kernel message as a sentence for the dialog.
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
    let body: String = c.collect();
    if body.ends_with('.') {
        format!("{first}{body}")
    } else {
        format!("{first}{body}.")
    }
}

/// Marks each station in the graphics area, with its size beside it: the row under the
/// pointer larger.
pub(super) fn draw(
    painter: &egui::Painter,
    project: impl Fn(Vec3) -> egui::Pos2,
    var: &VariableSize,
    model_edges: &[ModelEdge],
    hovered: Option<usize>,
) {
    let ctx = painter.ctx();
    let pal = Palette::for_ctx(ctx, ctx.style().visuals.dark_mode);
    let font = egui::FontId::proportional(12.0);
    for (k, s) in var.stations.iter().enumerate() {
        let Ok(ends) = vs::edge_ends_in(model_edges, s.edge) else { continue };
        let Some(p) = ends.point(s.from, s.percent) else { continue };
        let at = project(p);
        let hot = hovered == Some(k);
        let fill = if s.size.is_some() { pal.accent } else { pal.panel };
        painter.circle(at, if hot { 6.0 } else { 4.0 }, fill, Stroke::new(1.5, pal.accent));
        // A blank point is labelled only while its row is under the pointer.
        let label = match &s.size {
            Some(d) => format!("{} mm", d.text()),
            None if hot => "follows".to_string(),
            None => continue,
        };
        let galley = painter.layout_no_wrap(label, font.clone(), pal.text);
        let corner = at + egui::vec2(8.0, -8.0 - galley.size().y);
        let rect = egui::Rect::from_min_size(corner, galley.size()).expand(3.0);
        let border = if hot { pal.select } else { pal.border };
        painter.rect(rect, 3.0, pal.panel, Stroke::new(1.0, border), egui::StrokeKind::Outside);
        painter.galley(corner, galley, Color32::PLACEHOLDER);
    }
}

#[cfg(test)]
mod tests {
    use crate::headless::Headless;
    use anvil_model::FeatureKind;
    use serde_json::{json, Value};

    fn run(h: &mut Headless, cmd: Value) -> Value {
        let r = h.command(&cmd);
        assert_eq!(r["ok"], true, "{cmd} -> {r}");
        r
    }

    /// A widget's text: a button's label, or a plain label's value.
    fn text(w: &Value) -> &str {
        w["label"].as_str().or_else(|| w["value"].as_str()).unwrap_or("")
    }

    /// The centre of the `n`-th text field on the row labelled `row` in the dialog.
    fn field(h: &mut Headless, row: &str, n: usize) -> (f64, f64) {
        let w = run(h, json!({"cmd": "widgets"}));
        let list = w["widgets"].as_array().expect("widgets");
        let y = list.iter().find(|w| text(w) == row).expect("row")["center"][1].as_f64().expect("y");
        let mut on_row: Vec<f64> = list
            .iter()
            .filter(|w| w["role"] == "TextInput" && (w["center"][1].as_f64().unwrap_or(0.0) - y).abs() < 2.0)
            .map(|w| w["center"][0].as_f64().unwrap_or(0.0))
            .collect();
        on_row.sort_by(f64::total_cmp);
        (on_row[n], y)
    }

    fn type_into(h: &mut Headless, at: (f64, f64), text: &str) {
        run(h, json!({"cmd": "click", "x": at.0, "y": at.1}));
        run(h, json!({"cmd": "key", "key": "A", "modifiers": ["cmd"]}));
        run(h, json!({"cmd": "type", "text": text}));
    }

    #[test]
    fn variable_fillet_from_the_dialog() {
        let mut h = Headless::new();
        let box_part = "local s = anvil.sketch{ plane = 'top', rects = { { 0, 0, 40, 30 } } }\nanvil.extrude{ sketch = s, depth = 20 }";
        run(&mut h, json!({"cmd": "lua", "code": box_part}));
        run(&mut h, json!({"cmd": "command", "name": "Fillet"}));
        run(&mut h, json!({"cmd": "click", "model": [40, 10, 0]}));
        run(&mut h, json!({"cmd": "click", "label": "Variable size"}));
        // The second vertex to 6 mm; a negative size on a point is refused next to it.
        let v2 = field(&mut h, "Vertex 2", 0);
        type_into(&mut h, v2, "6");
        let w = run(&mut h, json!({"cmd": "widgets"}));
        let point = w["widgets"].as_array().expect("widgets").iter().filter(|w| text(w) == "Point").count();
        assert_eq!(point, 3, "three points by default");
        let first_point = field(&mut h, "Point", 1);
        type_into(&mut h, first_point, "-1");
        run(&mut h, json!({"cmd": "find", "label": "The size must be more than 0 mm."}));
        run(&mut h, json!({"cmd": "click", "label": "OK", "role": "Button"}));
        let st = run(&mut h, json!({"cmd": "state"}));
        let want = 24000.0 - (1.0 - std::f64::consts::PI / 4.0) * 20.0 * (4.0 + 12.0 + 36.0) / 3.0;
        let v = st["state"]["body"]["volume"].as_f64().expect("volume");
        assert!((v - want).abs() / want < 1e-5, "{v} vs {want}");
        let fillet = h.app.doc.features.iter().find_map(|f| match &f.kind {
            FeatureKind::Fillet(f) => f.variable.clone(),
            _ => None,
        });
        let var = fillet.expect("a variable fillet");
        assert_eq!(var.stations.len(), 5);
        // The refused entry left the point blank.
        assert!(var.stations.iter().filter(|s| !s.is_vertex()).all(|s| s.size.is_none()));
        // Undo takes the whole fillet away.
        run(&mut h, json!({"cmd": "command", "name": "Undo"}));
        assert!(!h.app.doc.features.iter().any(|f| matches!(f.kind, FeatureKind::Fillet(_))));
    }
}
