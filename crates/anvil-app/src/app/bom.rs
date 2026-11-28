//! The Bill of Materials window of an open assembly. Its rows are worked out again
//! whenever the assembly is solved, and the assembly is solved again when the file of
//! any component, at any depth, changes on disk (see `component_files.rs`), so the window
//! is always current. Clicking a row highlights every component it counts; a selected
//! component's row is highlighted in turn. A component whose file cannot be read keeps
//! its row, marked, with the reason. The views and their numbering follow "Bills of
//! materials" in `docs/re/assemblies-and-mates.md`.

use super::assembly::AsmSelection;
use super::AnvilApp;
use crate::file_error::{FileFailure, FileOp};
use crate::theme::{self, Icon, Palette};
use anvil_model::assembly::{BomRow, BomView};
use eframe::egui::{
    self, text::LayoutJob, text::TextWrapping, Color32, CornerRadius, FontId, Pos2, Rect, Response, RichText,
    Sense, Ui, Vec2, WidgetInfo, WidgetType,
};
use std::sync::Arc;

const HEADERS: [&str; 5] = ["Item", "Part number", "Description", "Configuration", "Qty"];
/// The widest each column grows before its text is cut short with an ellipsis.
const MAX_WIDTH: [f32; 5] = [72.0, 240.0, 320.0, 160.0, 56.0];
const ROW_HEIGHT: f32 = 22.0;
/// Space between columns, and before the first.
const GAP: f32 = 12.0;
/// One level of indent in the part number column: an icon and the space after it.
const INDENT: f32 = 18.0;
const FONT_SIZE: f32 = 13.0;
/// Room after the last column for the mark on a row whose file cannot be read.
const TAIL: f32 = 20.0;

/// The text of a row's cells, in column order.
fn cells(r: &BomRow) -> [String; 5] {
    [
        r.number.clone(),
        r.part_number.clone(),
        r.description.clone(),
        r.shown_configuration().to_string(),
        r.quantity.to_string(),
    ]
}

/// How far the part number is pushed right: its indent, and an icon for a subassembly.
fn lead(r: &BomRow) -> f32 {
    INDENT * r.level as f32 + if r.assembly { INDENT } else { 0.0 }
}

/// `text` on one line, cut short with an ellipsis past `width`.
fn line(ui: &Ui, text: &str, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_string(), FontId::proportional(FONT_SIZE), color);
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|f| f.layout_job(job))
}

fn text_width(ui: &Ui, text: &str) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(text.to_string(), FontId::proportional(FONT_SIZE), Color32::WHITE).size().x)
}

/// Each column's width: wide enough for its header and its longest cell, up to its limit.
fn widths(ui: &Ui, rows: &[(BomRow, [String; 5])]) -> [f32; 5] {
    let mut w = HEADERS.map(|h| text_width(ui, h));
    for (r, c) in rows {
        for k in 0..5 {
            let extra = if k == 1 { lead(r) } else { 0.0 };
            w[k] = w[k].max(text_width(ui, &c[k]) + extra);
        }
    }
    for k in 0..5 {
        w[k] = w[k].min(MAX_WIDTH[k]).ceil();
    }
    w
}

/// The left edge of each column in a row starting at `left`.
fn columns(left: f32, widths: &[f32; 5]) -> [f32; 5] {
    let mut x = left + GAP;
    let mut out = [0.0; 5];
    for k in 0..5 {
        out[k] = x;
        x += widths[k] + GAP;
    }
    out
}

fn total_width(widths: &[f32; 5]) -> f32 {
    widths.iter().sum::<f32>() + GAP * 5.0 + TAIL
}

fn header(ui: &mut Ui, widths: &[f32; 5]) {
    let p = Palette::of(ui);
    let w = total_width(widths).max(ui.available_width());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, ROW_HEIGHT), Sense::hover());
    let xs = columns(rect.left(), widths);
    for k in 0..5 {
        let g = line(ui, HEADERS[k], p.text_weak, widths[k]);
        let x = if k == 4 { xs[k] + widths[k] - g.size().x } else { xs[k] };
        ui.painter().galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, p.text_weak);
    }
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0_f32, p.border));
}

/// One row of the table, the full width of the window, selectable.
fn row(ui: &mut Ui, r: &BomRow, c: &[String; 5], widths: &[f32; 5], selected: bool) -> Response {
    let p = Palette::of(ui);
    let w = total_width(widths).max(ui.available_width());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_HEIGHT), Sense::click());
    let name = format!("{} {}", c[0], c[1]);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &name));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, CornerRadius::same(4), p.select_fill);
    } else if resp.hovered() {
        painter.rect_filled(rect, CornerRadius::same(4), p.hover);
    }
    let xs = columns(rect.left(), widths);
    let mid = rect.center().y;
    for k in 0..5 {
        let mut x = xs[k];
        let mut room = widths[k];
        if k == 1 {
            x += INDENT * r.level as f32;
            if r.assembly {
                let icon = Rect::from_min_size(Pos2::new(x, mid - 7.0), Vec2::splat(14.0));
                let ink = if r.error.is_some() { p.error } else { p.text_weak };
                theme::paint_icon(painter, icon, Icon::Assembly, ink, p.accent);
                x += INDENT;
            }
            room -= lead(r);
        }
        let color = match k {
            1 if r.error.is_some() => p.error,
            0 | 3 => p.text_weak,
            _ => p.text,
        };
        let g = line(ui, &c[k], color, room);
        // Quantities line up on the right, like numbers in a table should.
        let x = if k == 4 { xs[k] + widths[k] - g.size().x } else { x };
        painter.galley(Pos2::new(x, mid - g.size().y / 2.0), g, color);
    }
    if r.error.is_some() {
        let x = columns(rect.left(), widths)[4] + widths[4] + TAIL / 2.0;
        painter.circle_filled(Pos2::new(x, mid), 3.5, p.error);
    }
    resp
}

/// What hovering a row says: everything a cut-short cell may hide, and what is wrong.
fn tip(r: &BomRow) -> String {
    let mut lines = vec![r.part_number.clone()];
    if !r.description.is_empty() {
        lines.push(r.description.clone());
    }
    lines.push(r.path.clone());
    match &r.error {
        // Nothing of it is drawn, so there is nothing to show in the view.
        Some(e) => {
            lines.push(String::new());
            lines.push(format!("This file cannot be read: {e}"));
        }
        None => lines.push(match r.instances.len() {
            1 => "Click to show its one instance in the view".to_string(),
            n => format!("Click to show its {n} instances in the view"),
        }),
    }
    lines.join("\n")
}

/// What the line under the table says about the rows.
fn summary(rows: &[BomRow], view: BomView) -> String {
    let parts: usize = rows.iter().filter(|r| !r.assembly).map(|r| r.instances.len()).sum();
    let what = match view {
        BomView::TopLevel => "Parts and subassemblies of this assembly; not what is inside them.",
        BomView::PartsOnly => "Every part at every depth, counted in the whole assembly.",
        BomView::Indented => "Subassemblies with their parts below them, counted per subassembly.",
    };
    let count = match (rows.len(), view) {
        (1, _) => "1 row".to_string(),
        (n, BomView::PartsOnly) => format!("{n} rows, {parts} parts in all"),
        (n, _) => format!("{n} rows"),
    };
    let unread = rows.iter().filter(|r| r.error.is_some()).count();
    match unread {
        0 => format!("{count}. {what}"),
        1 => format!("{count}; 1 file cannot be read. {what}"),
        n => format!("{count}; {n} files cannot be read. {what}"),
    }
}

impl AnvilApp {
    pub(super) fn bom_window(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.asm else { return };
        if !s.bom {
            return;
        }
        // Opened by setting the flag alone (a test, an older script path): work it out now.
        if s.bom_rows.is_empty() && !s.asm.components.is_empty() {
            s.update_bom();
        }
        let mut open = true;
        let mut view = s.bom_view;
        let mut clicked = None;
        let mut export = false;
        let selection = s.selection;
        let rows: Vec<(BomRow, [String; 5])> = s.bom_rows.iter().map(|r| (r.clone(), cells(r))).collect();
        egui::Window::new("Bill of Materials").open(&mut open).resizable(true).show(ctx, |ui| {
            ui.horizontal(|ui| {
                for v in BomView::ALL {
                    ui.selectable_value(&mut view, v, v.label());
                }
                ui.separator();
                export = ui
                    .add_enabled(!rows.is_empty(), egui::Button::new("Export CSV…"))
                    .on_hover_text("Save this view as a CSV file for a spreadsheet or ERP")
                    .on_disabled_hover_text("Insert a component first; there is nothing to export yet")
                    .clicked();
            });
            ui.add_space(4.0);
            if rows.is_empty() {
                ui.label(RichText::new("Insert a component to begin.").size(11.5).weak());
                return;
            }
            let widths = widths(ui, &rows);
            header(ui, &widths);
            egui::ScrollArea::vertical().max_height(420.0).auto_shrink([true, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (i, (r, c)) in rows.iter().enumerate() {
                    let selected = match selection {
                        AsmSelection::BomRow(k) => k == i,
                        // A component selected in the tree: the row that counts it.
                        AsmSelection::Component(id) => r.instances.iter().any(|p| p.as_slice() == [id]),
                        _ => false,
                    };
                    if row(ui, r, c, &widths, selected).on_hover_text(tip(r)).clicked() {
                        clicked = Some(i);
                    }
                }
            });
            ui.add_space(4.0);
            let only: Vec<BomRow> = rows.iter().map(|(r, _)| r.clone()).collect();
            ui.label(RichText::new(summary(&only, view)).size(11.5).weak());
        });
        let Some(s) = &mut self.asm else { return };
        if view != s.bom_view {
            s.bom_view = view;
            s.update_bom();
            self.scene_dirty = true;
        }
        if let Some(i) = clicked {
            self.select_bom_row(i);
        }
        if export {
            self.export_bom_csv();
        }
        let Some(s) = &mut self.asm else { return };
        if !open {
            s.show_bom(false);
            self.scene_dirty = true;
        }
    }

    /// Asks where to save the bill of materials, in the view the window shows (top level
    /// when it is closed), and writes it there as CSV (Export Bill of Materials).
    pub(super) fn export_bom_csv(&mut self) {
        const TITLE: &str = "Export Bill of Materials";
        let Some(s) = &mut self.asm else {
            self.message = Some((TITLE.into(), "Open an assembly to export its bill of materials.".into()));
            return;
        };
        let view = s.bom_view;
        // The window's rows are current while it is open; work them out when it is not.
        let rows = if s.bom { s.bom_rows.clone() } else { s.asm.bom(&mut s.parts, view) };
        if rows.is_empty() {
            self.message = Some((
                TITLE.into(),
                "The assembly has no components yet. Insert one, then export again.".into(),
            ));
            return;
        }
        let name = format!("{} BOM.csv", s.name());
        let Some(path) = self.file_dialog(TITLE, || {
            rfd::FileDialog::new()
                .add_filter("CSV (comma separated)", &["csv"])
                .set_file_name(name)
                .save_file()
        }) else {
            return;
        };
        match anvil_model::assembly::save_bom_csv(&path, &rows) {
            Ok(()) => self.status = export_status(&path, &rows, view),
            Err(e) => self.file_failure = Some(FileFailure::io(FileOp::Export, &path, &e)),
        }
    }

    /// Selects a row of the bill of materials, highlighting the components it counts, or
    /// clears it when it is already selected.
    pub(super) fn select_bom_row(&mut self, i: usize) {
        let Some(s) = &mut self.asm else { return };
        let Some(r) = s.bom_rows.get(i) else { return };
        if s.selection == AsmSelection::BomRow(i) {
            s.selection = AsmSelection::None;
            self.status = "Selection cleared".into();
        } else {
            s.selection = AsmSelection::BomRow(i);
            let n = r.instances.len();
            let shown = match n {
                1 => "1 instance highlighted".to_string(),
                n => format!("{n} instances highlighted"),
            };
            self.status = match &r.error {
                Some(_) => format!("{}: {shown}; its file cannot be read, so it is not drawn", r.part_number),
                None => format!("{}: {shown}", r.part_number),
            };
        }
        self.scene_dirty = true;
    }
}

/// What the status bar says after an export.
fn export_status(path: &std::path::Path, rows: &[BomRow], view: BomView) -> String {
    let n = match rows.len() {
        1 => "1 row".to_string(),
        n => format!("{n} rows"),
    };
    let what = format!("Exported {n} ({}) to {}", view.label().to_lowercase(), path.display());
    match rows.iter().filter(|r| r.error.is_some()).count() {
        0 => what,
        1 => format!("{what}; 1 file cannot be read, and its Error column says why"),
        k => format!("{what}; {k} files cannot be read, and their Error column says why"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_of(number: &str, assembly: bool, instances: usize, error: bool) -> BomRow {
        BomRow {
            item: 1,
            number: number.into(),
            level: 0,
            assembly,
            part_number: "p".into(),
            description: String::new(),
            path: "p.anvprt".into(),
            configuration: None,
            quantity: instances,
            instances: (0..instances as u32).map(|k| vec![k]).collect(),
            error: error.then(|| "p.anvprt is missing".to_string()),
        }
    }

    #[test]
    fn the_summary_counts_rows_parts_and_unreadable_files() {
        let rows = [row_of("1", false, 1, false), row_of("2", false, 3, true), row_of("3", true, 2, false)];
        assert_eq!(
            summary(&rows, BomView::PartsOnly),
            "3 rows, 4 parts in all; 1 file cannot be read. Every part at every depth, counted in the \
             whole assembly."
        );
        assert_eq!(
            summary(&rows[..1], BomView::TopLevel),
            "1 row. Parts and subassemblies of this assembly; not what is inside them."
        );
        let bad = [row_of("1", false, 1, true), row_of("2", false, 1, true)];
        assert!(summary(&bad, BomView::Indented).starts_with("2 rows; 2 files cannot be read."));
        assert_eq!(cells(&rows[2])[3], "", "assemblies have no configuration");
        assert_eq!(cells(&rows[0])[3], "Default");
        assert!(tip(&rows[1]).ends_with("This file cannot be read: p.anvprt is missing"));
        assert!(!tip(&rows[1]).contains("Click"), "nothing of it is drawn");
        assert!(tip(&rows[0]).ends_with("Click to show its one instance in the view"));
        let to = std::path::Path::new("bom.csv");
        assert_eq!(
            export_status(to, &rows, BomView::Indented),
            "Exported 3 rows (indented) to bom.csv; 1 file cannot be read, and its Error column says why"
        );
        assert_eq!(export_status(to, &rows[..1], BomView::TopLevel), "Exported 1 row (top level) to bom.csv");
    }
}
