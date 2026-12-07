//! The sheet-metal flat pattern (issue #92): shown in place of the folded part with its
//! bend lines, a window with its size and bend table, and its DXF and bend-table exports.
//! The behaviour is specified in `docs/re/sheet-metal.md`, "Flat pattern".

use super::AnvilApp;
use crate::file_error::{FileFailure, FileOp};
use crate::sketcher::format_num;
use crate::theme::Palette;
use anvil_drawing::glam::{DVec2, DVec3};
use anvil_model::failure::Cause;
use anvil_model::flat_pattern::{describe, FlatPattern};
use eframe::egui;

/// Whether the flat pattern is shown, and what it was when the part was last rebuilt.
#[derive(Default)]
pub(super) struct FlatView {
    pub shown: bool,
    pub result: Option<Result<FlatPattern, Cause>>,
}

fn mm(x: f64) -> String {
    format!("{} mm", format_num(x))
}

/// Why there is no flat pattern, in the window or a message.
fn explain(c: &Cause) -> (String, String, Option<String>) {
    let (cause, suggestion, details) = describe(c);
    let mut first = cause.chars();
    let cause =
        first.next().map(|f| f.to_uppercase().collect::<String>() + first.as_str()).unwrap_or_default();
    (format!("{}.", cause.trim_end_matches('.')), suggestion, details)
}

fn k3(d: DVec3) -> anvil_kernel::Vec3 {
    anvil_kernel::Vec3 { x: d.x, y: d.y, z: d.z }
}

impl AnvilApp {
    /// Shows or hides the flat pattern (the Flat Pattern command).
    pub(super) fn toggle_flat_pattern(&mut self) {
        if !self.flat.shown && self.doc.sheet_metal.is_none() {
            self.message = Some((
                "Flat Pattern".into(),
                "Start the part with a Base Flange first; the flat pattern shows its sheet laid flat.".into(),
            ));
            return;
        }
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        self.flat.shown = !self.flat.shown;
        self.rebuild();
    }

    /// Whether the viewport shows the flat pattern rather than the part.
    pub(super) fn flat_on_screen(&self) -> bool {
        self.flat.shown
            && self.pick_body.is_none()
            && self.sketch.is_none()
            && !self.in_drawing()
            && !self.in_assembly()
    }

    /// Works the flat pattern out again after a rebuild, and returns the body to show in
    /// place of the part when it is on screen.
    pub(super) fn flat_body(&mut self) -> Option<anvil_kernel::Solid> {
        if !self.flat.shown {
            self.flat.result = None;
            return None;
        }
        let result = self.doc.flat_pattern(&self.state);
        let body = match &result {
            Ok(fp) if self.flat_on_screen() => {
                let placed: Vec<_> = fp.pieces.iter().map(|p| p.transformed(&fp.to_world)).collect();
                match anvil_model::exact::faceted(&placed) {
                    Ok(b) => Some(b),
                    Err(e) => {
                        self.status = format!("Flat pattern: {e}");
                        None
                    }
                }
            }
            _ => None,
        };
        self.flat.result = Some(result);
        body
    }

    /// The bend lines over the flat pattern: dashed, in the accent colour for bends up
    /// and the warning colour for bends down, each with its tag.
    pub(super) fn draw_bend_lines(&self, painter: &egui::Painter, rect: egui::Rect) {
        if !self.flat_on_screen() {
            return;
        }
        let Some(Ok(fp)) = &self.flat.result else { return };
        let ctx = painter.ctx();
        let pal = Palette::for_ctx(ctx, ctx.style().visuals.dark_mode);
        // A hair above the top face, so the line is not hidden in it.
        let lift = 0.01 * fp.thickness;
        let at = |p: DVec2| k3(fp.to_world.apply_point(DVec3::new(p.x, p.y, lift)));
        for b in &fp.bends {
            let color = if b.up { pal.accent } else { pal.warning };
            let (pa, pb) = (self.camera.project(at(b.a), rect), self.camera.project(at(b.b), rect));
            painter.extend(egui::Shape::dashed_line(&[pa, pb], egui::Stroke::new(1.6_f32, color), 6.0, 4.0));
            // The tag on a backdrop, so the dashes and edges under it do not garble it.
            let label = format!("{} {}", b.tag, if b.up { "UP" } else { "DOWN" });
            let galley = painter.layout_no_wrap(label, egui::FontId::proportional(11.0), color);
            let at = pa + (pb - pa) * 0.5 - galley.size() * 0.5;
            let back = egui::Rect::from_min_size(at, galley.size()).expand2(egui::vec2(4.0, 1.0));
            painter.rect_filled(back, 3.0, pal.float_fill);
            painter.galley(at, galley, color);
        }
    }

    /// The Flat Pattern window: the flat size, the bend table and the exports, or why
    /// there is no flat pattern. Closing it hides the flat pattern.
    pub(super) fn flat_window(&mut self, ctx: &egui::Context) {
        if !self.flat.shown || self.in_drawing() || self.in_assembly() {
            return;
        }
        let mut open = true;
        let mut export = None;
        let pal = Palette::for_ctx(ctx, ctx.style().visuals.dark_mode);
        // At the viewport's right, clear of the view toolbar, so the part stays in view.
        let corner = egui::pos2(ctx.screen_rect().right() - 16.0, self.view_rect.top().max(0.0) + 56.0);
        egui::Window::new("Flat Pattern")
            .open(&mut open)
            .resizable(false)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(corner)
            .show(ctx, |ui| match &self.flat.result {
                Some(Ok(fp)) => {
                    let size = fp.max - fp.min;
                    egui::Grid::new("flat-size").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                        ui.label("Flat size");
                        ui.label(format!("{} x {} mm", format_num(size.x), format_num(size.y)));
                        ui.end_row();
                        ui.label("Area");
                        ui.label(format!("{} mm\u{b2}", format_num(fp.area)));
                        ui.end_row();
                        ui.label("Thickness");
                        ui.label(mm(fp.thickness));
                        ui.end_row();
                        ui.label("K-factor");
                        ui.label(format_num(fp.k_factor));
                        ui.end_row();
                    });
                    ui.separator();
                    if fp.bends.is_empty() {
                        ui.weak("No bends: the part is a flat plate.");
                    } else {
                        egui::Grid::new("bend-table").striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                            for h in ["Bend", "Direction", "Angle", "Radius", "Allowance", "Feature"] {
                                ui.strong(h);
                            }
                            ui.end_row();
                            for b in &fp.bends {
                                ui.label(&b.tag);
                                ui.colored_label(
                                    if b.up { pal.accent } else { pal.warning },
                                    if b.up { "UP" } else { "DOWN" },
                                );
                                ui.label(format!("{}\u{b0}", format_num(b.angle)));
                                ui.label(mm(b.radius));
                                ui.label(mm(b.allowance));
                                ui.label(&b.feature);
                                ui.end_row();
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Export DXF...").clicked() {
                            export = Some(true);
                        }
                        if ui
                            .add_enabled(!fp.bends.is_empty(), egui::Button::new("Export Bend Table..."))
                            .clicked()
                        {
                            export = Some(false);
                        }
                    });
                    if !self.flat_on_screen() {
                        ui.weak("The folded part shows while a feature or sketch is being edited.");
                    }
                }
                Some(Err(e)) => {
                    let (cause, suggestion, details) = explain(e);
                    ui.colored_label(pal.error, cause);
                    ui.label(suggestion);
                    if let Some(d) = details {
                        egui::CollapsingHeader::new("Details").id_salt("flat-pattern-details").show(
                            ui,
                            |ui| {
                                ui.label(egui::RichText::new(d).monospace().size(11.0).color(pal.text_weak));
                            },
                        );
                    }
                }
                None => {
                    ui.weak("The flat pattern shows once the part is rebuilt.");
                }
            });
        match export {
            Some(true) => self.export_flat_dxf(),
            Some(false) => self.export_bend_table(),
            None => {}
        }
        if !open {
            self.toggle_flat_pattern();
        }
    }

    /// The flat pattern for an export, or a message saying why there is none.
    fn flat_for(&mut self, title: &str) -> Option<FlatPattern> {
        if self.doc.sheet_metal.is_none() {
            self.message = Some((
                title.into(),
                "Start the part with a Base Flange first; only sheet metal has a flat pattern.".into(),
            ));
            return None;
        }
        match self.doc.flat_pattern(&self.state) {
            Ok(fp) => Some(fp),
            Err(e) => {
                let (cause, suggestion, _) = explain(&e);
                self.message = Some((title.into(), format!("{cause} {suggestion}")));
                None
            }
        }
    }

    /// The part's file name without its extension, to name exports after.
    fn export_stem(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Part".into())
    }

    /// Writes the flat pattern as a DXF file the user picks.
    pub(super) fn export_flat_dxf(&mut self) {
        let title = "Export Flat Pattern DXF";
        let Some(fp) = self.flat_for(title) else { return };
        let name = format!("{} flat pattern.dxf", self.export_stem());
        let Some(path) = self.file_dialog(title, || {
            rfd::FileDialog::new().add_filter("DXF flat pattern", &["dxf"]).set_file_name(name).save_file()
        }) else {
            return;
        };
        let text = anvil_drawing::flat_dxf::write_flat_pattern_dxf(&fp);
        match std::fs::write(&path, text) {
            Ok(()) => self.status = format!("Exported {}", path.display()),
            Err(e) => self.file_failure = Some(FileFailure::io(FileOp::Export, &path, &e)),
        }
    }

    /// Writes the bend table as a CSV file the user picks.
    pub(super) fn export_bend_table(&mut self) {
        let title = "Export Bend Table";
        let Some(fp) = self.flat_for(title) else { return };
        if fp.bends.is_empty() {
            self.message = Some((title.into(), "The part has no bends, so there is no bend table.".into()));
            return;
        }
        let name = format!("{} bend table.csv", self.export_stem());
        let Some(path) = self.file_dialog(title, || {
            rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name(name).save_file()
        }) else {
            return;
        };
        match std::fs::write(&path, fp.bend_table_csv()) {
            Ok(()) => self.status = format!("Exported {}", path.display()),
            Err(e) => self.file_failure = Some(FileFailure::io(FileOp::Export, &path, &e)),
        }
    }
}
