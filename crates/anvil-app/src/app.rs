//! Main application window.

use crate::camera::{Camera, StdView};
use crate::file_error::{FileFailure, FileOp, Kind};
use crate::render::{Renderer, SceneData};
use crate::sketcher::{self, OverDefine, SkSel, SketchSession, Tool};
use crate::theme::{self, Icon, Palette, RowLook};
use anvil_kernel::{EdgeRef, FaceId, Mesh, ModelEdge, Vec2, Vec3};
use anvil_model::*;
use anvil_model::{fastener_boss, hole, measure, snap_hook};
use eframe::egui::{self, Color32, Key, Modifiers, RichText, Sense, Stroke};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod assembly;
mod autosave;
mod bom;
mod component_drag;
mod component_files;
mod configs;
mod drawing;
mod interference;
use configs::{ConfigUi, Manager};
mod navigation;
mod scripting;
mod sheet_metal;
mod variable_size;
pub use scripting::BUILTIN_COMMANDS;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Selection {
    None,
    Plane(PlaneRef),
    Face(FaceId),
    Feature(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Features,
    Sketch,
    SheetMetal,
    Evaluate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanePurpose {
    Sketch,
    RefPlane,
}

enum Editor {
    /// Waiting for the user to pick a plane or planar face.
    PickPlane(PlanePurpose),
    /// Editing a feature live. Cancel restores `before`.
    Feature { id: u32, before: Box<Document>, is_new: bool, bufs: HashMap<&'static str, String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingAction {
    New,
    NewAssembly,
    NewDrawing,
    Open,
    OpenSample,
    Exit,
}

#[derive(Default)]
struct Windows {
    properties: bool,
    equations: bool,
    mass: bool,
    dfm: bool,
    about: bool,
}

/// Properties of another program's file (a SOLIDWORKS part, say): the file's own, shown
/// read-only, and AnvilCAD's own for it, which are edited here and kept in its sidecar.
struct FilePropsWindow {
    sheet: anvil_io::props::sidecar::Sheet,
    /// What the file is and how to convert its geometry.
    about: String,
    new_name: String,
    unsaved: bool,
    status: Option<String>,
}

const CLOSE_UNSAVED: &str = "Save the AnvilCAD properties, or discard the changes.";

/// The design-for-manufacturing check window's state.
struct DfmState {
    process: dfm::Process,
    report: Option<dfm::DfmReport>,
    /// The part changed since the report was made.
    stale: bool,
    /// The finding whose faces are highlighted.
    focus: Option<usize>,
    /// The material the report was made for.
    material: Option<String>,
    /// The printer, for the 3D printing processes.
    print: dfm::PrintSettings,
}

/// Build directions offered by the Check Design window, with their labels.
const BUILD_DIRECTIONS: [(Vec3, &str); 6] = [
    (Vec3::Y, "+Y (Top up)"),
    (Vec3 { x: 0.0, y: -1.0, z: 0.0 }, "-Y (upside down)"),
    (Vec3::Z, "+Z (Front up)"),
    (Vec3 { x: 0.0, y: 0.0, z: -1.0 }, "-Z (Back up)"),
    (Vec3::X, "+X (Right up)"),
    (Vec3 { x: -1.0, y: 0.0, z: 0.0 }, "-X (Left up)"),
];

pub struct AnvilApp {
    doc: Document,
    committed: Document,
    saved: Document,
    undo: Vec<Document>,
    redo: Vec<Document>,
    state: BuildState,
    mesh: Mesh,
    edges: Vec<[Vec3; 2]>,
    scene_dirty: bool,
    renderer: Arc<Mutex<Renderer>>,
    camera: Camera,
    fit_pending: bool,
    path: Option<PathBuf>,
    selection: Selection,
    /// Where the selected face was clicked, so a hole can go there.
    face_click: Option<(FaceId, Vec3)>,
    hover_face: Option<FaceId>,
    dfm: DfmState,
    sketch: Option<SketchSession>,
    editor: Option<Editor>,
    tab: Tab,
    windows: Windows,
    message: Option<(String, String)>,
    /// A file that could not be opened, saved, imported or exported, shown like `message`
    /// with the reason and what to try, and the system's words under Details.
    file_failure: Option<FileFailure>,
    file_props: Option<FilePropsWindow>,
    confirm: Option<PendingAction>,
    show_edges: bool,
    /// The dark theme is on.
    dark: bool,
    rename: Option<(u32, String)>,
    status: String,
    last_title: String,
    allow_close: bool,
    /// Autosave and crash recovery; see `app/autosave.rs`.
    autosave: autosave::Autosave,
    dragging: bool,
    new_var: String,
    new_prop: String,
    screenshot: Option<(PathBuf, u32)>,
    view_rect: egui::Rect,
    /// While editing a fillet, chamfer or shell: the body before that feature, which is shown
    /// and picked from.
    pick_body: Option<PickBody>,
    hover_edge: Option<EdgeRef>,
    /// The Variable size list of the fillet or chamfer being edited.
    variable_ui: variable_size::VariableUi,
    /// `Some` when file dialogs are answered by a script instead of the native dialog
    /// (the headless harness): each answer is a path, or `None` for Cancel.
    scripted_dialogs: Option<VecDeque<Option<PathBuf>>>,
    /// File dialogs asked for since the harness last looked, with the answer each got.
    dialog_log: Vec<DialogRequest>,
    /// The Measure window's picks, while it is open.
    measure: Option<Vec<measure::Pick>>,
    /// The configuration manager and its windows.
    cfg: ConfigUi,
    /// init.lua, user key bindings, user commands and the command palette.
    scripting: scripting::Scripting,
    /// The assembly open in the window, when one is: the part fields are then unused.
    asm: Option<assembly::AsmSession>,
    /// The drawing open in the window, when one is: the part fields are then unused.
    drw: Option<drawing::DrawingSession>,
    /// The 3D mouse, when one is in use.
    mouse3d: navigation::Mouse3dInput,
}

/// A file dialog the app asked for while dialogs were scripted.
#[derive(Clone, Debug)]
pub struct DialogRequest {
    pub title: &'static str,
    pub answer: Option<PathBuf>,
}

struct PickBody {
    solid: anvil_kernel::Solid,
    edges: Vec<ModelEdge>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickKind {
    Edges,
    Faces,
}

impl AnvilApp {
    pub fn new(
        ctx: &egui::Context,
        open: Option<PathBuf>,
        screenshot: Option<PathBuf>,
        edit_sketch: Option<u32>,
    ) -> AnvilApp {
        theme::apply(ctx, false);

        let doc = Document::new();
        let mut app = AnvilApp {
            committed: doc.clone(),
            saved: doc.clone(),
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
            state: BuildState::default(),
            mesh: Mesh::default(),
            edges: Vec::new(),
            scene_dirty: true,
            renderer: Arc::new(Mutex::new(Renderer::new())),
            camera: Camera::default(),
            fit_pending: true,
            path: None,
            selection: Selection::None,
            face_click: None,
            hover_face: None,
            dfm: DfmState {
                process: dfm::Process::CncMachining,
                report: None,
                stale: false,
                focus: None,
                material: None,
                print: dfm::PrintSettings::defaults(dfm::Process::Fdm),
            },
            sketch: None,
            editor: None,
            tab: Tab::Features,
            windows: Windows::default(),
            message: None,
            file_failure: None,
            file_props: None,
            confirm: None,
            show_edges: true,
            dark: false,
            rename: None,
            status: "Ready".into(),
            last_title: String::new(),
            allow_close: false,
            autosave: Default::default(),
            dragging: false,
            new_var: String::new(),
            new_prop: String::new(),
            screenshot: screenshot.map(|p| (p, 0)),
            view_rect: egui::Rect::NOTHING,
            pick_body: None,
            hover_edge: None,
            variable_ui: Default::default(),
            scripted_dialogs: None,
            dialog_log: Vec::new(),
            measure: None,
            cfg: ConfigUi::default(),
            scripting: scripting::Scripting::default(),
            asm: None,
            drw: None,
            mouse3d: navigation::Mouse3dInput::default(),
        };
        if let Some(p) = open {
            if p.as_os_str() == "--sample" {
                app.load_document(crate::sample::sample_part(), None);
            } else {
                app.open_path(&p);
            }
        }
        app.rebuild();
        if let Some(id) = edit_sketch {
            app.edit_sketch(id);
            app.fit_pending = true;
        }
        app
    }

    // ----- document state -------------------------------------------------------------

    /// Opens a window by name (for the command line): properties, mass or dfm.
    pub fn show_window(&mut self, name: &str) {
        match name {
            "properties" => self.windows.properties = true,
            "mass" => self.windows.mass = true,
            "dfm" => self.open_dfm(),
            _ => {}
        }
    }

    /// Assigns a library material by name (for the command line).
    pub fn set_material(&mut self, name: &str) {
        if let Some(m) = Material::library().into_iter().find(|m| m.name == name) {
            self.doc.material = Some(m);
        }
    }

    fn open_dfm(&mut self) {
        self.windows.dfm = true;
        if self.dfm.report.is_none() || self.dfm.stale {
            self.run_dfm();
        }
    }

    fn run_dfm(&mut self) {
        let material = self.doc.material.as_ref().map(|m| m.resolved());
        self.dfm.report =
            Some(dfm::check_with(&self.state.body, material.as_ref(), self.dfm.process, &self.dfm.print));
        self.dfm.material = material.map(|m| m.name);
        self.dfm.stale = false;
        self.dfm.focus = None;
        self.scene_dirty = true;
    }

    fn rebuild(&mut self) {
        if self.in_drawing() {
            self.update_views();
            return;
        }
        if self.in_assembly() {
            self.refresh_assembly();
            return;
        }
        // Edits to configured parameters belong to the active configuration.
        self.doc.capture_configuration();
        self.state = self.doc.rebuild();
        if self.dfm.report.is_some() {
            self.dfm.stale = true;
        }
        if self.pick_target().is_none() {
            self.pick_body = None;
        }
        // A section view shows the part cut open, unless edges or faces are being picked.
        let sectioned = match (&self.doc.section, &self.pick_body) {
            (Some(v), None) if v.on => match self.doc.section_body(v, &self.state) {
                Ok(s) => Some(s),
                Err(e) => {
                    self.status = format!("Section view: {e}");
                    None
                }
            },
            _ => None,
        };
        let shown =
            self.pick_body.as_ref().map(|p| &p.solid).or(sectioned.as_ref()).unwrap_or(&self.state.body);
        self.mesh = shown.tessellate();
        self.edges = shown.feature_edges();
        self.scene_dirty = true;
        if let Some(s) = &mut self.sketch {
            if let Some(st) = self.state.sketch_status.get(&s.feature) {
                s.status = st.clone();
            }
        }
        let errs = self.state.errors.len();
        self.status =
            if errs == 0 { "Rebuild OK".into() } else { format!("Rebuild finished with {errs} error(s)") };
    }

    fn load_document(&mut self, doc: Document, path: Option<PathBuf>) {
        self.leave_assembly();
        self.leave_drawing();
        self.doc = doc;
        self.committed = self.doc.clone();
        self.saved = if path.is_some() { self.doc.clone() } else { Document::new() };
        self.undo.clear();
        self.redo.clear();
        self.path = path;
        self.sketch = None;
        self.editor = None;
        self.selection = Selection::None;
        self.fit_pending = true;
        self.cfg.reset();
        self.rebuild();
    }

    fn is_dirty(&self) -> bool {
        if let Some(d) = &self.drw {
            return d.is_dirty();
        }
        match &self.asm {
            Some(s) => s.is_dirty(),
            None => self.doc != self.saved,
        }
    }

    fn commit_if_changed(&mut self) {
        let editing_feature = matches!(self.editor, Some(Editor::Feature { .. }));
        if !self.dragging && !editing_feature && self.doc != self.committed {
            self.undo.push(std::mem::replace(&mut self.committed, self.doc.clone()));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    fn can_undo(&self) -> bool {
        match (&self.drw, &self.asm) {
            (Some(d), _) => d.can_undo(),
            (None, Some(a)) => !a.undo.is_empty(),
            (None, None) => !self.undo.is_empty(),
        }
    }

    fn can_redo(&self) -> bool {
        match (&self.drw, &self.asm) {
            (Some(d), _) => d.can_redo(),
            (None, Some(a)) => !a.redo.is_empty(),
            (None, None) => !self.redo.is_empty(),
        }
    }

    fn undo(&mut self) {
        if self.in_drawing() {
            self.drawing_undo(false);
            return;
        }
        if self.in_assembly() {
            self.assembly_undo(false);
            return;
        }
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.doc, prev));
            self.after_history_jump();
        }
    }

    fn redo(&mut self) {
        if self.in_drawing() {
            self.drawing_undo(true);
            return;
        }
        if self.in_assembly() {
            self.assembly_undo(true);
            return;
        }
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.doc, next));
            self.after_history_jump();
        }
    }

    fn after_history_jump(&mut self) {
        self.committed = self.doc.clone();
        self.editor = None;
        self.cfg.props = None;
        if let Some(s) = &mut self.sketch {
            s.selection.clear();
            s.dim_edit = None;
            s.cancel_pending();
            if self.doc.sketch(s.feature).is_none() {
                self.sketch = None;
            }
        }
        self.rebuild();
    }

    fn title(&self) -> String {
        if let Some(s) = &self.drw {
            return format!("{}{} - AnvilCAD", s.name(), if s.is_dirty() { " *" } else { "" });
        }
        if let Some(s) = &self.asm {
            return format!("{}{} - AnvilCAD", s.name(), if s.is_dirty() { " *" } else { "" });
        }
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Part1".into());
        format!("{}{} - AnvilCAD", name, if self.is_dirty() { " *" } else { "" })
    }

    fn part_name(&self) -> String {
        if let Some(s) = &self.drw {
            return s.name();
        }
        if let Some(s) = &self.asm {
            return s.name();
        }
        self.path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Part1".into())
    }

    // ----- files -------------------------------------------------------------------------

    /// Asks the user for a file. While dialogs are scripted the next queued answer is used
    /// (Cancel when the queue is empty), so a headless run never opens a native window.
    fn file_dialog(
        &mut self,
        title: &'static str,
        native: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<PathBuf> {
        let Some(queue) = &mut self.scripted_dialogs else { return native() };
        let answer = queue.pop_front().flatten();
        self.dialog_log.push(DialogRequest { title, answer: answer.clone() });
        answer
    }

    fn request(&mut self, a: PendingAction) {
        if self.is_dirty() {
            self.confirm = Some(a);
        } else {
            self.perform(a);
        }
    }

    fn perform(&mut self, a: PendingAction) {
        match a {
            PendingAction::New => self.start_new_part(),
            PendingAction::NewAssembly => self.new_assembly(),
            PendingAction::NewDrawing => self.new_drawing(),
            PendingAction::OpenSample => self.load_document(crate::sample::sample_part(), None),
            PendingAction::Open => {
                let picked = self.file_dialog("Open", || {
                    rfd::FileDialog::new()
                        .add_filter(
                            "AnvilCAD, STEP and SOLIDWORKS files",
                            &[
                                "anvprt",
                                "anvasm",
                                anvil_drawing::DRAWING_EXT,
                                "anvprtdot",
                                "fprt",
                                "step",
                                "stp",
                                "sldprt",
                                "sldasm",
                                "slddrw",
                                "prtdot",
                            ],
                        )
                        .add_filter("AnvilCAD part", &["anvprt"])
                        .add_filter("AnvilCAD assembly", &[anvil_model::assembly::ASSEMBLY_EXT])
                        .add_filter("AnvilCAD drawing", &[anvil_drawing::DRAWING_EXT])
                        .add_filter("STEP", &["step", "stp"])
                        .add_filter("AnvilCAD part template", &["anvprtdot"])
                        .add_filter(
                            "SOLIDWORKS",
                            &["sldprt", "sldasm", "slddrw", "prtdot", "asmdot", "drwdot"],
                        )
                        .pick_file()
                });
                if let Some(p) = picked {
                    self.open_path(&p);
                }
            }
            PendingAction::Exit => {
                self.allow_close = true;
            }
        }
    }

    fn open_path(&mut self, p: &Path) {
        match anvil_io::solidworks::identify(p) {
            Ok(Some(info)) => {
                use anvil_io::props::{sidecar, ReadOptions};
                let sheet =
                    sidecar::Sheet::open(p, &ReadOptions::from_env(), sidecar::store_from_env().as_deref());
                self.file_props = Some(FilePropsWindow {
                    sheet,
                    about: info.explanation(),
                    new_name: String::new(),
                    unsaved: false,
                    status: None,
                });
                return;
            }
            Err(e) => {
                self.file_failure = Some(FileFailure::io(FileOp::Open, p, &e));
                return;
            }
            Ok(None) => {}
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext == "step" || ext == "stp" {
            self.import_step(p);
            return;
        }
        if ext == anvil_drawing::DRAWING_EXT {
            self.open_drawing(p);
            return;
        }
        if ext == anvil_model::assembly::ASSEMBLY_EXT {
            self.open_assembly(p);
            return;
        }
        let is_template = p.extension().map(|e| e.eq_ignore_ascii_case(PART_TEMPLATE_EXT)).unwrap_or(false);
        match Document::load(p) {
            Ok(d) if is_template => self.load_document(Document::from_template(&d), None),
            Ok(d) => self.load_document(d, Some(p.to_path_buf())),
            Err(e) => self.file_failure = Some(FileFailure::file(FileOp::Open, Kind::Part, p, &e)),
        }
    }

    /// Opens a STEP file as a new, unsaved part made of imported bodies.
    fn import_step(&mut self, p: &Path) {
        let text = match std::fs::read(p) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                self.file_failure = Some(FileFailure::io(FileOp::Import, p, &e));
                return;
            }
        };
        let source = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match anvil_model::step::document_from_step(&text, &source) {
            Ok((doc, report)) => {
                self.load_document(doc, None);
                self.message = Some(("STEP import".into(), report.summary()));
            }
            Err(e) => self.file_failure = Some(FileFailure::step(p, &e)),
        }
    }

    fn save(&mut self, save_as: bool) {
        if self.in_drawing() {
            self.save_drawing(save_as);
            return;
        }
        if self.in_assembly() {
            self.save_assembly(save_as);
            return;
        }
        let path = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => {
                let name = format!("{}.{PART_EXT}", self.part_name());
                self.file_dialog("Save As", || {
                    rfd::FileDialog::new()
                        .add_filter("AnvilCAD part", &[PART_EXT])
                        .set_file_name(name)
                        .save_file()
                })
            }
        };
        let Some(path) = path else { return };
        match self.doc.save(&path) {
            Ok(()) => {
                self.path = Some(path.clone());
                self.saved = self.doc.clone();
                self.status = format!("Saved {}", path.display());
            }
            Err(e) => self.file_failure = Some(FileFailure::file(FileOp::Save, Kind::Part, &path, &e)),
        }
    }

    fn save_template(&mut self) {
        if let Some(path) = self.file_dialog("Save Template", || {
            rfd::FileDialog::new()
                .add_filter("AnvilCAD part template", &[PART_TEMPLATE_EXT])
                .set_file_name(format!("Template.{PART_TEMPLATE_EXT}"))
                .save_file()
        }) {
            match self.doc.save(&path) {
                Ok(()) => self.status = format!("Template saved to {}", path.display()),
                Err(e) => self.file_failure = Some(FileFailure::file(FileOp::Save, Kind::Part, &path, &e)),
            }
        }
    }

    fn export(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some(("Export".into(), "There is no solid body to export yet.".into()));
            return;
        }
        let name = format!("{}.step", self.part_name());
        if let Some(path) = self.file_dialog("Export", || {
            rfd::FileDialog::new()
                .add_filter("STEP AP214", &["step", "stp"])
                .add_filter("3MF (3D printing)", &["3mf"])
                .add_filter("STL", &["stl"])
                .add_filter("Wavefront OBJ", &["obj"])
                .set_file_name(name)
                .save_file()
        }) {
            match self.write_export(&path) {
                Ok(how) => self.status = format!("Exported {}{how}", path.display()),
                Err(e) => self.file_failure = Some(FileFailure::io(FileOp::Export, &path, &e)),
            }
        }
    }

    /// Writes the part or assembly to `path` in the format its extension names, and says
    /// how (" (exact geometry)" for an exact STEP file, the body count for a 3MF file).
    fn write_export(&mut self, path: &Path) -> std::io::Result<String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let name = self.part_name();
        if ext == "3mf" {
            let package = self.print_package();
            let n = package.objects.len();
            std::fs::write(path, anvil_io::threemf::write(&package)?)?;
            return Ok(match n {
                1 => String::new(),
                n => format!(" ({n} bodies)"),
            });
        }
        // Exact geometry when the whole part was built exactly, facets otherwise.
        let exact = (ext == "step" || ext == "stp")
            .then(|| anvil_model::step::exact_step(&self.state, &name))
            .flatten();
        match exact {
            Some(text) => std::fs::write(path, text).map(|()| " (exact geometry)".into()),
            None => anvil_io::export_by_extension(&self.state.body, path, &name).map(|()| String::new()),
        }
    }

    /// The bodies a 3MF file holds: each visible part of an assembly, at every depth, in place;
    /// each body of a multibody part; or the part's one body. Each carries its part's
    /// material, shown in the colour AnvilCAD draws bodies in.
    fn print_package(&mut self) -> anvil_io::threemf::Package {
        use anvil_io::threemf::{Material as PrintMaterial, Object, Package};
        let color = crate::render::BODY_COLOR.map(|c| (c * 255.0).round() as u8);
        let material =
            |m: &Option<Material>| m.as_ref().map(|m| PrintMaterial { name: m.name.clone(), color });
        let title = self.part_name();
        if let Some(s) = &mut self.asm {
            let mut objects = Vec::new();
            let (placed, _) = s.asm.placed_parts(&mut s.parts);
            for p in placed.iter().filter(|p| !p.hidden) {
                // Components that failed to load are listed in the assembly's errors already.
                if let Ok(part) = s.parts.get(&p.file, p.configuration.as_deref()) {
                    objects.push(Object {
                        name: p.name.clone(),
                        solid: part.state.body.transformed(&p.placement),
                        material: material(&part.doc.material),
                    });
                }
            }
            return Package { title, objects };
        }
        let mut objects = Vec::new();
        if let Some(bodies) = self.state.exact.as_ref().filter(|b| b.len() > 1) {
            let names: HashMap<u32, String> =
                self.doc.features.iter().map(|f| (f.id, f.name.clone())).collect();
            for (k, b) in bodies.iter().enumerate() {
                let Ok(solid) = anvil_model::exact::faceted(std::slice::from_ref(b)) else {
                    // A body that will not tessellate on its own goes out with the rest.
                    objects.clear();
                    break;
                };
                let name = match self.state.body_names.get(k) {
                    Some(&r) => body_label(&self.state.body_names, &names, r),
                    None => format!("Body {}", k + 1),
                };
                objects.push(Object { name, solid, material: material(&self.doc.material) });
            }
        }
        if objects.is_empty() {
            objects.push(Object {
                name: title.clone(),
                solid: self.state.body.clone(),
                material: material(&self.doc.material),
            });
        }
        Package { title, objects }
    }

    // ----- commands -------------------------------------------------------------------

    fn start_sketch(&mut self, plane: PlaneRef) {
        let frame = match plane.standard_frame() {
            Some(f) => Some(f),
            None => match plane {
                PlaneRef::Face(f) => self.state.body.planar_face_frame(f),
                PlaneRef::Feature(id) => self.state.frames.get(&id).copied(),
                _ => None,
            },
        };
        let Some(frame) = frame else {
            self.message = Some(("Sketch".into(), "Select a plane or a planar face.".into()));
            return;
        };
        let id = self.doc.add_feature(FeatureKind::Sketch(SketchFeature::new(plane)));
        self.editor = None;
        self.enter_sketch(id, frame);
    }

    fn enter_sketch(&mut self, id: u32, frame: anvil_kernel::Frame) {
        let mut s = SketchSession::new(id, frame);
        s.pick_px = self.snap_px();
        if let Some(st) = self.state.sketch_status.get(&id) {
            s.status = st.clone();
        } else if let Some(sf) = self.doc.sketch_mut(id) {
            // A sketch the rebuild has not solved yet (one just started): solve it now, so
            // its status is its own rather than the solver's default (which reads as over
            // defined).
            s.status = sf.sketch.solve();
        }
        self.camera.normal_to(&frame);
        self.camera.target = frame.origin;
        self.sketch = Some(s);
        self.tab = Tab::Sketch;
        self.selection = Selection::Feature(id);
    }

    fn edit_sketch(&mut self, id: u32) {
        // Make sure the sketch's plane is current before editing.
        self.rebuild();
        let frame = self
            .state
            .frames
            .get(&id)
            .copied()
            .or_else(|| self.doc.sketch(id).and_then(|s| s.plane.standard_frame()));
        match frame {
            Some(f) => self.enter_sketch(id, f),
            None => {
                self.message = Some((
                    "Edit Sketch".into(),
                    "This sketch's plane could not be resolved. Fix the features it depends on first.".into(),
                ))
            }
        }
    }

    fn exit_sketch(&mut self) {
        if let Some(s) = self.sketch.take() {
            // An empty new sketch is just removed.
            if let Some(sf) = self.doc.sketch(s.feature) {
                if sf.sketch.entities.is_empty() && self.doc.dependents(s.feature).is_empty() {
                    self.doc.delete_feature(s.feature);
                } else {
                    self.selection = Selection::Feature(s.feature);
                }
            }
        }
        self.tab = Tab::Features;
        self.rebuild();
    }

    /// The sketch a solid feature should use: the open sketch, or the selected one.
    fn target_sketch(&self) -> Option<u32> {
        if let Some(s) = &self.sketch {
            return Some(s.feature);
        }
        match self.selection {
            Selection::Feature(id) if self.doc.sketch(id).is_some() => Some(id),
            _ => None,
        }
    }

    fn begin_feature(&mut self, make: impl FnOnce(&Document, u32) -> Option<FeatureKind>) {
        let Some(sk) = self.target_sketch() else {
            self.message = Some((
                "Select a sketch".into(),
                "Select a sketch in the feature tree (or open one), then run the command.".into(),
            ));
            return;
        };
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let before = self.doc.clone();
        let Some(kind) = make(&self.doc, sk) else { return };
        let id = self.doc.add_feature(kind);
        self.open_editor(id, before, true);
    }

    fn open_editor(&mut self, id: u32, before: Document, is_new: bool) {
        let mut bufs = HashMap::new();
        if let Some(f) = self.doc.feature(id) {
            match &f.kind {
                FeatureKind::Extrude(e) => {
                    bufs.insert("depth", e.depth.text());
                }
                FeatureKind::Revolve(r) => {
                    bufs.insert("angle", r.angle.text());
                }
                FeatureKind::Plane(p) => {
                    bufs.insert("offset", p.offset.text());
                }
                FeatureKind::LinearPattern(p) => {
                    bufs.insert("spacing", p.spacing.text());
                    bufs.insert("count", p.count.text());
                }
                FeatureKind::CircularPattern(p) => {
                    bufs.insert("angle", p.total_angle.text());
                    bufs.insert("count", p.count.text());
                }
                FeatureKind::Sketch(_) => {
                    self.edit_sketch(id);
                    return;
                }
                FeatureKind::ImportedBody(_) => {}
                FeatureKind::Fillet(f) => {
                    bufs.insert("radius", f.radius.text());
                    match &f.profile {
                        FilletProfile::ConicRho { rho } => {
                            bufs.insert("rho", rho.text());
                        }
                        FilletProfile::ConicRadius { radius } => {
                            bufs.insert("conic", radius.text());
                        }
                        _ => {}
                    }
                }
                FeatureKind::Chamfer(c) => {
                    bufs.insert("distance", c.distance.text());
                    if let ChamferKind::AngleDistance { angle, .. } = &c.kind {
                        bufs.insert("angle", angle.text());
                    }
                }
                FeatureKind::Shell(s) => {
                    bufs.insert("thickness", s.thickness.text());
                }
                FeatureKind::Hole(h) => bufs = hole_bufs(h),
                FeatureKind::FastenerBoss(b) => bufs = boss_bufs(b),
                FeatureKind::SnapHook(h) => bufs = hook_bufs(h),
                _ => {}
            }
        }
        self.editor = Some(Editor::Feature { id, before: Box::new(before), is_new, bufs });
        self.selection = Selection::Feature(id);
        if self.pick_target().is_some() {
            self.compute_pick_body(id);
        }
        self.rebuild();
    }

    fn cmd_extrude(&mut self, op: BodyOp) {
        self.begin_feature(|_, sk| {
            Some(FeatureKind::Extrude(ExtrudeFeature {
                sketch: sk,
                end: if op == BodyOp::Cut { EndCondition::ThroughAll } else { EndCondition::Blind },
                depth: Dim::Value(10.0),
                reverse: false,
                op,
                ..Default::default()
            }))
        });
    }

    fn cmd_revolve(&mut self, op: BodyOp) {
        let mut err = None;
        self.begin_feature(|doc, sk| {
            let sketch = &doc.sketch(sk)?.sketch;
            let lines: Vec<usize> =
                (0..sketch.entities.len()).filter(|&e| sketch.entities[e].is_line()).collect();
            let axis =
                lines.iter().copied().find(|&e| sketch.entities[e].construction).or(lines.first().copied());
            match axis {
                Some(axis) => Some(FeatureKind::Revolve(RevolveFeature {
                    sketch: sk,
                    axis,
                    angle: Dim::Value(360.0),
                    op,
                    ..Default::default()
                })),
                None => {
                    err = Some("A revolve needs a line in the sketch to use as its axis. Add a centerline.");
                    None
                }
            }
        });
        if let Some(e) = err {
            self.message = Some(("Revolve".into(), e.into()));
        }
    }

    fn cmd_pattern(&mut self, circular: bool) {
        let seed = match self.selection {
            Selection::Feature(id) => match self.doc.feature(id).map(|f| &f.kind) {
                Some(
                    FeatureKind::Extrude(_)
                    | FeatureKind::Revolve(_)
                    | FeatureKind::Hole(_)
                    | FeatureKind::Sweep(_)
                    | FeatureKind::LinearPattern(_)
                    | FeatureKind::CircularPattern(_)
                    | FeatureKind::Mirror(_),
                ) => Some(id),
                _ => None,
            },
            _ => None,
        };
        let Some(seed) = seed else {
            self.message = Some((
                "Pattern".into(),
                "Select an extrude, revolve or hole feature in the tree to pattern.".into(),
            ));
            return;
        };
        let before = self.doc.clone();
        let kind = if circular {
            FeatureKind::CircularPattern(CircularPatternFeature {
                features: vec![seed],
                axis: Axis::Y,
                total_angle: Dim::Value(360.0),
                count: Dim::Value(4.0),
                ..Default::default()
            })
        } else {
            FeatureKind::LinearPattern(LinearPatternFeature {
                features: vec![seed],
                direction: Axis::X,
                spacing: Dim::Value(20.0),
                count: Dim::Value(3.0),
                ..Default::default()
            })
        };
        let id = self.doc.add_feature(kind);
        self.open_editor(id, before, true);
    }

    /// Mirrors the selected feature in the Right plane (changed in its panel), or the
    /// whole body when no feature is selected.
    fn cmd_mirror(&mut self) {
        let seed = match self.selection {
            Selection::Feature(id) => match self.doc.feature(id).map(|f| &f.kind) {
                Some(FeatureKind::Sketch(_) | FeatureKind::Plane(_)) | None => None,
                Some(_) => Some(id),
            },
            _ => None,
        };
        if seed.is_none() && self.state.body.is_empty() {
            self.message = Some(("Mirror".into(), "There is nothing to mirror yet.".into()));
            return;
        }
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Mirror(MirrorFeature {
            plane: PlaneRef::Right,
            features: seed.into_iter().collect(),
            bodies: seed.is_none(),
            plane2: None,
            seed_only: false,
        }));
        self.open_editor(id, before, true);
    }

    /// Sweeps the selected sketch's profile along the newest other sketch.
    fn cmd_sweep(&mut self) {
        let Some(profile) = self.target_sketch() else {
            self.message = Some((
                "Sweep".into(),
                "Select the profile's sketch; the path is the newest other sketch.".into(),
            ));
            return;
        };
        let path = self
            .doc
            .features
            .iter()
            .rev()
            .find(|f| f.id != profile && matches!(f.kind, FeatureKind::Sketch(_)))
            .map(|f| f.id);
        let Some(path) = path else {
            self.message = Some(("Sweep".into(), "Draw the path in a second sketch first.".into()));
            return;
        };
        self.begin_feature(|_, _| {
            Some(FeatureKind::Sweep(SweepFeature { profile: Some(profile), path, ..Default::default() }))
        });
    }

    /// Lofts between the two newest sketches, in tree order.
    fn cmd_loft(&mut self) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let mut sketches: Vec<u32> = self
            .doc
            .features
            .iter()
            .filter(|f| matches!(f.kind, FeatureKind::Sketch(_)))
            .map(|f| f.id)
            .collect();
        if sketches.len() < 2 {
            self.message = Some(("Loft".into(), "Draw the two profiles in two sketches first.".into()));
            return;
        }
        let profiles = sketches.split_off(sketches.len() - 2);
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Loft(LoftFeature { profiles, op: BodyOp::Boss }));
        self.open_editor(id, before, true);
    }

    /// Convert Entities: the edges of the face the sketch lies on, or of the face last
    /// clicked, copied into the open sketch.
    fn cmd_convert(&mut self) {
        let Some(sk) = self.sketch.as_ref().map(|s| s.feature) else { return };
        let face = match self.doc.sketch(sk).map(|s| s.plane) {
            Some(PlaneRef::Face(f)) => Some(f),
            _ => self.face_click.map(|(f, _)| f),
        };
        let Some(face) = face else {
            self.message = Some((
                "Convert Entities".into(),
                "Sketch on a face, or click a face before opening the sketch.".into(),
            ));
            return;
        };
        let edges = anvil_model::convert::face_edges(&self.state, face);
        match self.doc.convert_entities(sk, &self.state, &edges) {
            Ok(n) => self.status = format!("Converted {n} edge(s) into the sketch"),
            Err(e) => self.message = Some(("Convert Entities".into(), e)),
        }
        self.rebuild();
    }

    fn cmd_rib(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some(("Rib".into(), "There is no part for a rib to meet yet.".into()));
            return;
        }
        self.begin_feature(|_, sk| {
            Some(FeatureKind::Rib(RibFeature {
                sketch: sk,
                thickness: Dim::Value(2.0),
                sides: RibSides::Both,
                normal_to_sketch: false,
                flip: false,
                natural: false,
            }))
        });
    }

    /// Starts a Base Flange on the selected sketch. The first one gives the part its
    /// sheet-metal parameters, with a bend radius the part's material allows.
    fn cmd_base_flange(&mut self) {
        let fresh = self.doc.sheet_metal.is_none();
        self.begin_feature(|_, sk| Some(FeatureKind::BaseFlange(BaseFlangeFeature::new(sk))));
        let started = match &self.editor {
            Some(Editor::Feature { id, is_new: true, .. }) => {
                matches!(self.doc.feature(*id).map(|f| &f.kind), Some(FeatureKind::BaseFlange(_)))
            }
            _ => false,
        };
        if fresh && started {
            let mut params = SheetMetal::default();
            let t = 2.0;
            if let Some((min, _)) = self.doc.min_bend_radius(t) {
                if min > 2.0 {
                    params.bend_radius = Dim::Value(min);
                }
            }
            self.doc.sheet_metal = Some(params);
            self.rebuild();
        }
    }

    /// Starts a Flange (or a Hem) waiting for its edge to be picked.
    fn cmd_sheet_edge(&mut self, hem: bool) {
        let what = if hem { "Hem" } else { "Flange" };
        if self.doc.sheet_metal.is_none() || self.state.body.is_empty() {
            self.message = Some((
                what.into(),
                format!(
                    "Start the part with a Base Flange first; a {} goes on an edge of its sheet.",
                    what.to_lowercase()
                ),
            ));
            return;
        }
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let before = self.doc.clone();
        let kind = if hem {
            FeatureKind::Hem(HemFeature::default())
        } else {
            FeatureKind::Flange(FlangeFeature::default())
        };
        let id = self.doc.add_feature(kind);
        self.open_editor(id, before, true);
    }

    /// The body features, in the Bodies menu's order. Each starts on every body; the
    /// panel picks them.
    fn cmd_body(&mut self, which: usize) {
        if self.state.body_names.is_empty() {
            self.message =
                Some(("Bodies".into(), "There are no bodies yet (or the part is faceted).".into()));
            return;
        }
        let all: Vec<BodyRef> = self.state.body_names.clone();
        let z = || [Dim::Value(0.0), Dim::Value(0.0), Dim::Value(0.0)];
        let kind = match which {
            0 => FeatureKind::Combine(CombineFeature { op: CombineOp::Add, main: None, bodies: all }),
            1 => FeatureKind::MoveCopy(MoveCopyFeature {
                bodies: vec![],
                copies: 0,
                translate: z(),
                rotate: z(),
                origin: None,
            }),
            2 => FeatureKind::DeleteBody(DeleteBodyFeature {
                bodies: all.into_iter().take(1).collect(),
                keep: false,
            }),
            3 => FeatureKind::Split(SplitFeature {
                planes: self.selected_plane().into_iter().collect(),
                bodies: vec![],
            }),
            _ => FeatureKind::Scale(ScaleFeature {
                bodies: vec![],
                about: ScaleAbout::Centroid,
                factors: [Dim::Value(1.0), Dim::Value(1.0), Dim::Value(1.0)],
            }),
        };
        let before = self.doc.clone();
        let id = self.doc.add_feature(kind);
        self.open_editor(id, before, true);
    }

    /// A reference axis: the axis of the selected round face, else where the Right and
    /// Top planes meet.
    fn cmd_axis(&mut self) {
        let kind = match self.selection {
            Selection::Face(f)
                if !matches!(
                    self.state.body.face_polygons(f).next().map(|p| p.tag.surface),
                    Some(anvil_kernel::SurfaceKind::Plane) | None
                ) =>
            {
                AxisKind::Face(f)
            }
            _ => AxisKind::TwoPlanes(PlaneRef::Right, PlaneRef::Top),
        };
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Axis(AxisFeature { kind, reverse: false }));
        self.open_editor(id, before, true);
    }

    /// A reference point: the centre of the selected face, else the centre of mass.
    fn cmd_point(&mut self) {
        let kind = match self.selection {
            Selection::Face(f) => PointFeature::FaceCenter(f),
            _ => PointFeature::CenterOfMass,
        };
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Point(kind));
        self.open_editor(id, before, true);
    }

    fn cmd_coordsys(&mut self) {
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::CoordSys(CoordSysFeature::default()));
        self.open_editor(id, before, true);
    }

    fn cmd_draft(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some(("Draft".into(), "There is no body to draft yet.".into()));
            return;
        }
        let neutral = self.selected_plane().unwrap_or(PlaneRef::Front);
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Draft(DraftFeature {
            neutral,
            faces: Vec::new(),
            angle: Dim::Value(5.0),
            reverse: false,
            propagation: Propagation::None,
        }));
        self.open_editor(id, before, true);
    }

    fn cmd_dome(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some(("Dome".into(), "There is no body to dome yet.".into()));
            return;
        }
        let faces = match self.selection {
            Selection::Face(f) => vec![f],
            _ => Vec::new(),
        };
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Dome(DomeFeature {
            faces,
            height: Dim::Value(5.0),
            reverse: false,
            elliptical: false,
        }));
        self.open_editor(id, before, true);
    }

    /// A lip along a rim, made from the selected flat face (or with no face, to pick them
    /// in the editor); the editor turns it into a groove. See
    /// `docs/re/fastening-features.md` ("Lips and grooves").
    fn cmd_lip_groove(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some((
                "Lip and Groove".into(),
                "There is no part yet. Make and shell the case first, then put a lip or groove on its rim."
                    .into(),
            ));
            return;
        }
        let faces = match self.selection {
            Selection::Face(f) if self.state.body.planar_face_frame(f).is_some() => vec![f],
            _ => Vec::new(),
        };
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::LipGroove(LipGrooveFeature::new(LipOrGroove::Lip, faces)));
        self.open_editor(id, before, true);
    }

    fn selected_plane(&self) -> Option<PlaneRef> {
        match self.selection {
            Selection::Plane(p) => Some(p),
            Selection::Face(f) if self.state.body.planar_face_frame(f).is_some() => Some(PlaneRef::Face(f)),
            Selection::Feature(id) => match self.doc.feature(id)?.kind {
                FeatureKind::Plane(_) => Some(PlaneRef::Feature(id)),
                _ => None,
            },
            _ => None,
        }
    }

    fn cmd_sketch(&mut self) {
        if let Some(p) = self.selected_plane() {
            self.start_sketch(p);
        } else {
            self.editor = Some(Editor::PickPlane(PlanePurpose::Sketch));
        }
    }

    /// The feature being edited when it picks edges or faces from the model.
    fn pick_target(&self) -> Option<(u32, PickKind)> {
        let Some(Editor::Feature { id, .. }) = &self.editor else { return None };
        match self.doc.feature(*id)?.kind {
            FeatureKind::Fillet(_)
            | FeatureKind::Chamfer(_)
            | FeatureKind::Flange(_)
            | FeatureKind::Hem(_) => Some((*id, PickKind::Edges)),
            FeatureKind::Shell(_)
            | FeatureKind::Draft(_)
            | FeatureKind::Dome(_)
            | FeatureKind::LipGroove(_) => Some((*id, PickKind::Faces)),
            _ => None,
        }
    }

    /// Rebuilds the model as it stands before `id`, for picking.
    fn compute_pick_body(&mut self, id: u32) {
        let mut d = self.doc.clone();
        d.rollback = d.index_of(id);
        let solid = d.rebuild().body;
        self.pick_body = Some(PickBody { edges: solid.model_edges(), solid });
    }

    fn cmd_edge_treatment(&mut self, chamfer: bool) {
        if self.state.body.is_empty() {
            self.message = Some(("Fillet".into(), "There is no body to fillet yet.".into()));
            return;
        }
        let before = self.doc.clone();
        let kind = if chamfer {
            FeatureKind::Chamfer(ChamferFeature {
                edges: Vec::new(),
                distance: Dim::Value(1.0),
                kind: ChamferKind::EqualDistance,
                tangent_propagation: true,
                variable: None,
            })
        } else {
            FeatureKind::Fillet(FilletFeature {
                edges: Vec::new(),
                radius: Dim::Value(2.0),
                profile: FilletProfile::Circular,
                tangent_propagation: true,
                variable: None,
            })
        };
        let id = self.doc.add_feature(kind);
        self.open_editor(id, before, true);
    }

    fn cmd_shell(&mut self) {
        if self.state.body.is_empty() {
            self.message = Some(("Shell".into(), "There is no body to shell yet.".into()));
            return;
        }
        let remove = match self.selection {
            Selection::Face(f) => vec![f],
            _ => Vec::new(),
        };
        let before = self.doc.clone();
        let id =
            self.doc.add_feature(FeatureKind::Shell(ShellFeature { remove, thickness: Dim::Value(1.0) }));
        self.open_editor(id, before, true);
    }

    /// Holes go at the points of a sketch: the selected (or open) sketch, or a new sketch
    /// on the selected planar face with one point at its middle.
    fn cmd_hole(&mut self) {
        let title = "Hole";
        if let Some(sk) = self.target_sketch() {
            let has_points = self.doc.sketch(sk).is_some_and(|s| !hole::positions(&s.sketch).is_empty());
            if !has_points {
                self.message = Some((
                    title.into(),
                    "Holes go at the sketch's points. Add points with the Point tool, then click Hole."
                        .into(),
                ));
                return;
            }
            self.begin_feature(|_, sk| Some(FeatureKind::Hole(default_hole(sk))));
            return;
        }
        let face = match self.selection {
            Selection::Face(f) => self.state.body.planar_face_frame(f).map(|fr| (f, fr)),
            _ => None,
        };
        let Some((face, frame)) = face else {
            self.message = Some((
                title.into(),
                "Select a planar face, or a sketch with points, then click Hole.".into(),
            ));
            return;
        };
        let before = self.doc.clone();
        let mut sf = SketchFeature::new(PlaneRef::Face(face));
        let at = match self.face_click {
            Some((f, p)) if f == face => p,
            _ => face_centroid(&self.state.body, face),
        };
        sf.sketch.add_point(frame.to_local(at));
        let sk = self.doc.add_feature(FeatureKind::Sketch(sf));
        let id = self.doc.add_feature(FeatureKind::Hole(default_hole(sk)));
        self.open_editor(id, before, true);
    }

    /// Fastener bosses go at the points of a sketch, like holes: the selected (or open)
    /// sketch, or a new sketch on the selected flat face with one point where it was
    /// clicked. See `docs/re/fastening-features.md`.
    fn cmd_fastener_boss(&mut self) {
        let title = "Fastener Boss";
        if let Some(sk) = self.target_sketch() {
            let has_points = self.doc.sketch(sk).is_some_and(|s| !hole::positions(&s.sketch).is_empty());
            if !has_points {
                self.message = Some((
                    title.into(),
                    "Bosses go at the sketch's points. Add points with the Point tool, then click Fastener Boss."
                        .into(),
                ));
                return;
            }
            self.begin_feature(|_, sk| Some(FeatureKind::FastenerBoss(default_boss(sk))));
            return;
        }
        let face = match self.selection {
            Selection::Face(f) => self.state.body.planar_face_frame(f).map(|fr| (f, fr)),
            _ => None,
        };
        let Some((face, frame)) = face else {
            self.message = Some((
                title.into(),
                "Select the flat face the boss stands on, such as the inside floor of a shell, or a sketch with points, then click Fastener Boss."
                    .into(),
            ));
            return;
        };
        let before = self.doc.clone();
        let mut sf = SketchFeature::new(PlaneRef::Face(face));
        let at = match self.face_click {
            Some((f, p)) if f == face => p,
            _ => face_centroid(&self.state.body, face),
        };
        sf.sketch.add_point(frame.to_local(at));
        let sk = self.doc.add_feature(FeatureKind::Sketch(sf));
        let id = self.doc.add_feature(FeatureKind::FastenerBoss(default_boss(sk)));
        self.open_editor(id, before, true);
    }

    /// Snap hooks go at the points of a sketch, like fastener bosses: the selected (or
    /// open) sketch, or a new sketch on the selected flat face with one point where it was
    /// clicked, the hook pointing out over the nearer edge. See `docs/re/snap-hooks.md`.
    fn cmd_snap_hook(&mut self) {
        let title = "Snap Hook";
        if let Some(sk) = self.target_sketch() {
            let has_points = self.doc.sketch(sk).is_some_and(|s| !hole::positions(&s.sketch).is_empty());
            if !has_points {
                self.message = Some((
                    title.into(),
                    "Hooks go at the sketch's points. Add points with the Point tool, then click Snap Hook."
                        .into(),
                ));
                return;
            }
            self.begin_feature(|_, sk| Some(FeatureKind::SnapHook(SnapHookFeature::new(sk, 0.0))));
            return;
        }
        let face = match self.selection {
            Selection::Face(f) => self.state.body.planar_face_frame(f).map(|fr| (f, fr)),
            _ => None,
        };
        let Some((face, frame)) = face else {
            self.message = Some((
                title.into(),
                "Select the flat face the hook stands on, near the edge it should hook over, or a sketch with points, then click Snap Hook."
                    .into(),
            ));
            return;
        };
        let before = self.doc.clone();
        let mut sf = SketchFeature::new(PlaneRef::Face(face));
        let middle = frame.to_local(face_centroid(&self.state.body, face));
        let at = match self.face_click {
            Some((f, p)) if f == face => frame.to_local(p),
            _ => middle,
        };
        sf.sketch.add_point(at);
        let sk = self.doc.add_feature(FeatureKind::Sketch(sf));
        let id = self.doc.add_feature(FeatureKind::SnapHook(SnapHookFeature::new(sk, outward(middle, at))));
        self.open_editor(id, before, true);
    }

    fn cmd_plane(&mut self) {
        if let Some(p) = self.selected_plane() {
            self.create_ref_plane(p);
        } else {
            self.editor = Some(Editor::PickPlane(PlanePurpose::RefPlane));
        }
    }

    fn create_ref_plane(&mut self, base: PlaneRef) {
        let before = self.doc.clone();
        let id = self.doc.add_feature(FeatureKind::Plane(PlaneFeature {
            base,
            offset: Dim::Value(10.0),
            flip: false,
            ..Default::default()
        }));
        self.open_editor(id, before, true);
    }

    fn plane_picked(&mut self, p: PlaneRef) {
        match self.editor {
            Some(Editor::PickPlane(PlanePurpose::Sketch)) => self.start_sketch(p),
            Some(Editor::PickPlane(PlanePurpose::RefPlane)) => self.create_ref_plane(p),
            _ => {}
        }
    }

    fn delete_selected_feature(&mut self) {
        if let Selection::Feature(id) = self.selection {
            let gone = self.doc.delete_feature(id);
            self.status = format!("Deleted {} feature(s)", gone.len());
            self.selection = Selection::None;
            self.rebuild();
        }
    }

    // ----- UI: top bars ---------------------------------------------------------------

    /// The header: AnvilCAD's mark, the menus, the part's name, and undo, redo and rebuild.
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let pal = Palette::of(ui);
        egui::menu::bar(ui, |ui| {
            let (mark, _) = ui.allocate_exact_size(egui::vec2(30.0, 26.0), Sense::hover());
            theme::paint_mark(ui.painter(), mark.shrink2(egui::vec2(3.0, 5.0)), pal.text, pal.accent);
            ui.add_space(4.0);
            ui.menu_button("File", |ui| {
                if ui.button("New            Ctrl+N").clicked() {
                    ui.close_menu();
                    self.request(PendingAction::New);
                }
                if ui.button("New Assembly").clicked() {
                    ui.close_menu();
                    self.request(PendingAction::NewAssembly);
                }
                let model_open = !self.in_drawing();
                if ui
                    .add_enabled(model_open, egui::Button::new("New Drawing"))
                    .on_hover_text(
                        "A drawing of the open part or assembly, with the standard views (and a BOM table for an assembly)",
                    )
                    .clicked()
                {
                    ui.close_menu();
                    self.request(PendingAction::NewDrawing);
                }
                if ui.button("Open...        Ctrl+O").clicked() {
                    ui.close_menu();
                    self.request(PendingAction::Open);
                }
                if ui.button("Insert Component...").clicked() {
                    ui.close_menu();
                    self.insert_component();
                }
                ui.separator();
                if ui.button("Save           Ctrl+S").clicked() {
                    ui.close_menu();
                    self.save(false);
                }
                if ui.button("Save As...").clicked() {
                    ui.close_menu();
                    self.save(true);
                }
                if ui.add_enabled(!self.in_drawing(), egui::Button::new("Save as Part Template...")).clicked()
                {
                    ui.close_menu();
                    self.save_template();
                }
                if ui
                    .add_enabled(!self.in_drawing(), egui::Button::new("Export (STEP / STL / OBJ)..."))
                    .clicked()
                {
                    ui.close_menu();
                    self.export();
                }
                if ui.add_enabled(self.in_drawing(), egui::Button::new("Export PDF...")).clicked() {
                    ui.close_menu();
                    self.export_drawing_pdf();
                }
                if ui.add_enabled(self.in_drawing(), egui::Button::new("Export DXF...")).clicked() {
                    ui.close_menu();
                    self.export_drawing_dxf();
                }
                ui.separator();
                if ui.button("Properties...").clicked() {
                    ui.close_menu();
                    self.windows.properties = true;
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.close_menu();
                    self.request(PendingAction::Exit);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.add_enabled(self.can_undo(), egui::Button::new("Undo   Ctrl+Z")).clicked() {
                    ui.close_menu();
                    self.undo();
                }
                if ui.add_enabled(self.can_redo(), egui::Button::new("Redo   Ctrl+Y")).clicked() {
                    ui.close_menu();
                    self.redo();
                }
                ui.separator();
                if ui.button("Rebuild   Ctrl+B").clicked() {
                    ui.close_menu();
                    self.rebuild();
                }
            });
            ui.menu_button("View", |ui| {
                for (i, v) in StdView::ALL.iter().enumerate() {
                    if ui.button(format!("{:<12} Ctrl+{}", v.label(), i + 1)).clicked() {
                        ui.close_menu();
                        self.camera.set_view(*v);
                        self.fit_pending = true;
                    }
                }
                if ui.button("Zoom to Fit    F").clicked() {
                    ui.close_menu();
                    self.fit_pending = true;
                }
                ui.checkbox(&mut self.show_edges, "Shaded with edges");
                ui.separator();
                if ui.checkbox(&mut self.dark, "Dark theme").changed() {
                    theme::apply(ui.ctx(), self.dark);
                }
            });
            ui.menu_button("Tools", |ui| {
                if ui.button("Equations...").clicked() {
                    ui.close_menu();
                    self.windows.equations = true;
                }
                if ui.button("Mass Properties...").clicked() {
                    ui.close_menu();
                    self.windows.mass = true;
                }
                if ui.button("Check Design (DFM)...").clicked() {
                    ui.close_menu();
                    self.open_dfm();
                }
                ui.separator();
                for (label, name) in [
                    ("Command Palette...  Ctrl+Shift+P", "Command Palette"),
                    ("Run Script...", "Run Script..."),
                    ("Reload Config", "Reload Config"),
                    ("Edit Config...", "Edit Config"),
                ] {
                    if ui.button(label).clicked() {
                        ui.close_menu();
                        let ctx = ui.ctx().clone();
                        if let Err(e) = self.run_builtin(&ctx, name) {
                            self.status = e;
                        }
                    }
                }
                let user: Vec<(String, String)> = self
                    .scripting
                    .engine
                    .as_ref()
                    .map(|e| {
                        e.config.commands.iter().map(|c| (c.name.clone(), c.description.clone())).collect()
                    })
                    .unwrap_or_default();
                if !user.is_empty() {
                    ui.separator();
                    for (name, desc) in user {
                        if ui.button(&name).on_hover_text(desc).clicked() {
                            ui.close_menu();
                            let ctx = ui.ctx().clone();
                            if let Err(e) = self.run_command(&ctx, &name) {
                                self.status = format!("{name}: {e}");
                            }
                        }
                    }
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Open Sample Part").clicked() {
                    ui.close_menu();
                    self.request(PendingAction::OpenSample);
                }
                if ui.button("About AnvilCAD").clicked() {
                    ui.close_menu();
                    self.windows.about = true;
                }
            });

            // The part's name, centred in the header and painted (not a widget) so it does
            // not clash with the tree's top row in the harness.
            let bar = ui.max_rect();
            let dirty = self.is_dirty();
            let name = self.part_name();
            let galley = ui.painter().layout_no_wrap(name, egui::FontId::proportional(13.0), pal.text);
            let pos =
                egui::pos2(bar.center().x - galley.size().x / 2.0, bar.center().y - galley.size().y / 2.0);
            let end = pos.x + galley.size().x;
            if pos.x > ui.cursor().left() + 20.0 {
                ui.painter().galley(pos, galley, pal.text);
                if dirty {
                    ui.painter().circle_filled(egui::pos2(end + 8.0, bar.center().y), 3.0, pal.accent);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if theme::icon_button(ui, Icon::Rebuild, "Rebuild", "Rebuild (Ctrl+B)", None).clicked() {
                    self.rebuild();
                }
                let r = ui.add_enabled_ui(self.can_redo(), |ui| {
                    theme::icon_button(ui, Icon::Redo, "Redo", "Redo (Ctrl+Y)", None)
                });
                if r.inner.clicked() {
                    self.redo();
                }
                let r = ui.add_enabled_ui(self.can_undo(), |ui| {
                    theme::icon_button(ui, Icon::Undo, "Undo", "Undo (Ctrl+Z)", None)
                });
                if r.inner.clicked() {
                    self.undo();
                }
            });
        });
    }

    /// The command bar: tabs, then the open tab's commands in captioned groups.
    fn command_manager(&mut self, ui: &mut egui::Ui) {
        if self.in_drawing() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                theme::tab(ui, "Drawing", true);
            });
            let pal = Palette::of(ui);
            let y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, pal.border));
            ui.add_space(4.0);
            theme::command_bar(ui, "drawing", |ui| self.drawing_commands(ui));
            return;
        }
        if self.in_assembly() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                theme::tab(ui, "Assembly", true);
            });
            let pal = Palette::of(ui);
            let y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, pal.border));
            ui.add_space(4.0);
            theme::command_bar(ui, "assembly", |ui| self.assembly_commands(ui));
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (t, label) in [
                (Tab::Features, "Features"),
                (Tab::Sketch, "Sketch"),
                (Tab::SheetMetal, "Sheet Metal"),
                (Tab::Evaluate, "Evaluate"),
            ] {
                if theme::tab(ui, label, self.tab == t).on_hover_text("Ctrl+Page Up / Page Down").clicked() {
                    self.tab = t;
                }
            }
        });
        let pal = Palette::of(ui);
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, pal.border));
        ui.add_space(4.0);
        let key = match self.tab {
            Tab::Features => "features",
            Tab::Sketch if self.sketch.is_some() => "sketching",
            Tab::Sketch => "sketch",
            Tab::SheetMetal => "sheetmetal",
            Tab::Evaluate => "evaluate",
        };
        theme::command_bar(ui, key, |ui| match self.tab {
            Tab::Features => {
                theme::command_group(ui, "Body", |ui| {
                    if theme::command_button(ui, Icon::Extrude, "Extruded Boss/Base", None).clicked() {
                        self.cmd_extrude(BodyOp::Boss);
                    }
                    if theme::command_button(ui, Icon::Revolve, "Revolved Boss/Base", None).clicked() {
                        self.cmd_revolve(BodyOp::Boss);
                    }
                    if theme::command_button(ui, Icon::ExtrudeCut, "Extruded Cut", None).clicked() {
                        self.cmd_extrude(BodyOp::Cut);
                    }
                    if theme::command_button(ui, Icon::RevolveCut, "Revolved Cut", None).clicked() {
                        self.cmd_revolve(BodyOp::Cut);
                    }
                });
                theme::group_rule(ui);
                theme::command_group(ui, "Pattern", |ui| {
                    if theme::command_button(ui, Icon::LinearPattern, "Linear Pattern", None).clicked() {
                        self.cmd_pattern(false);
                    }
                    if theme::command_button(ui, Icon::CircularPattern, "Circular Pattern", None).clicked() {
                        self.cmd_pattern(true);
                    }
                    if theme::command_button(ui, Icon::MirrorFeature, "Mirror", None).clicked() {
                        self.cmd_mirror();
                    }
                });
                theme::group_rule(ui);
                theme::command_group(ui, "Modify", |ui| {
                    if theme::command_button(ui, Icon::Fillet, "Fillet", None).clicked() {
                        self.cmd_edge_treatment(false);
                    }
                    if theme::command_button(ui, Icon::Chamfer, "Chamfer", None).clicked() {
                        self.cmd_edge_treatment(true);
                    }
                    if theme::command_button(ui, Icon::Shell, "Shell", None).clicked() {
                        self.cmd_shell();
                    }
                    if theme::command_button(ui, Icon::Hole, "Hole", None).clicked() {
                        self.cmd_hole();
                    }
                    if theme::command_button(ui, Icon::Sweep, "Sweep", None)
                        .on_hover_text("Swept Boss/Base")
                        .clicked()
                    {
                        self.cmd_sweep();
                    }
                    if theme::command_button(ui, Icon::Loft, "Loft", None)
                        .on_hover_text("Lofted Boss/Base")
                        .clicked()
                    {
                        self.cmd_loft();
                    }
                    if theme::command_button(ui, Icon::Draft, "Draft", None).clicked() {
                        self.cmd_draft();
                    }
                    if theme::command_button(ui, Icon::Dome, "Dome", None).clicked() {
                        self.cmd_dome();
                    }
                    if theme::command_button(ui, Icon::Rib, "Rib", None).clicked() {
                        self.cmd_rib();
                    }
                    // Features that make the halves of a case fit and fasten together.
                    match command_menu(
                        ui,
                        Icon::FastenerBoss,
                        "Fastening",
                        &[
                            (Icon::FastenerBoss, "Fastener Boss"),
                            (Icon::LipGroove, "Lip and Groove"),
                            (Icon::SnapHook, "Snap Hook"),
                        ],
                    ) {
                        Some(0) => self.cmd_fastener_boss(),
                        Some(1) => self.cmd_lip_groove(),
                        Some(2) => self.cmd_snap_hook(),
                        _ => {}
                    }
                    if let Some(i) = command_menu(
                        ui,
                        Icon::Bodies,
                        "Bodies",
                        &[
                            (Icon::Bodies, "Combine"),
                            (Icon::Bodies, "Move/Copy Bodies"),
                            (Icon::Bodies, "Delete/Keep Bodies"),
                            (Icon::Bodies, "Split"),
                            (Icon::Bodies, "Scale"),
                        ],
                    ) {
                        self.cmd_body(i);
                    }
                });
                theme::group_rule(ui);
                theme::command_group(ui, "Reference", |ui| {
                    match command_menu(
                        ui,
                        Icon::Plane,
                        "Reference",
                        &[
                            (Icon::Plane, "Plane"),
                            (Icon::Axis, "Axis"),
                            (Icon::RefPoint, "Point"),
                            (Icon::CoordSys, "Coordinate System"),
                        ],
                    ) {
                        Some(0) => self.cmd_plane(),
                        Some(1) => self.cmd_axis(),
                        Some(2) => self.cmd_point(),
                        Some(3) => self.cmd_coordsys(),
                        _ => {}
                    }
                });
            }
            Tab::Sketch => {
                if self.sketch.is_none() {
                    theme::command_group(ui, "Start", |ui| {
                        if theme::command_button(ui, Icon::Sketch, "Sketch", None).clicked() {
                            self.cmd_sketch();
                        }
                    });
                    ui.add_space(8.0);
                    ui.weak("Select a plane or planar face, then click Sketch.");
                } else if let Some(s) = self.sketch.as_mut() {
                    theme::command_group(ui, "Draw", |ui| {
                        tool_family_button(ui, s, &[Tool::Select]);
                        for family in sketcher::DRAW_FAMILIES {
                            tool_family_button(ui, s, family);
                        }
                        tool_family_button(ui, s, &[Tool::Dimension]);
                    });
                    theme::group_rule(ui);
                    let mut toggle = false;
                    theme::command_group(ui, "Modify", |ui| {
                        for family in sketcher::MODIFY_FAMILIES {
                            tool_family_button(ui, s, family);
                        }
                        toggle = theme::command_button(ui, Icon::Construction, "Construction", None)
                            .on_hover_text("Construction Geometry: toggle the selected entities")
                            .clicked();
                    });
                    if toggle {
                        if let Some(sf) = self.doc.sketch_mut(s.feature) {
                            if s.toggle_construction(sf) {
                                s.status = sf.sketch.solve();
                            } else {
                                self.status =
                                    "Select sketch entities to make them construction geometry.".into();
                            }
                        }
                    }
                    theme::group_rule(ui);
                    let mut exit = false;
                    let mut convert = false;
                    theme::command_group(ui, "Finish", |ui| {
                        convert = theme::command_button(ui, Icon::Convert, "Convert", None)
                                .on_hover_text("Convert Entities: copy the edges of the sketch's face (or the face last clicked) into the sketch")
                                .clicked();
                        exit = theme::command_button(ui, Icon::ExitSketch, "Exit Sketch", None).clicked();
                    });
                    if convert {
                        self.cmd_convert();
                    }
                    if exit {
                        self.exit_sketch();
                    }
                }
            }
            Tab::SheetMetal => {
                theme::command_group(ui, "Sheet Metal", |ui| {
                    if theme::command_button(ui, Icon::BaseFlange, "Base Flange", None)
                        .on_hover_text("Make a plate from a closed sketch, or a bent part from open lines")
                        .clicked()
                    {
                        self.cmd_base_flange();
                    }
                    if theme::command_button(ui, Icon::Flange, "Flange", None)
                        .on_hover_text("Bend a wall up from a straight edge of the sheet")
                        .clicked()
                    {
                        self.cmd_sheet_edge(false);
                    }
                    if theme::command_button(ui, Icon::Hem, "Hem", None)
                        .on_hover_text("Fold an edge of the sheet back over itself")
                        .clicked()
                    {
                        self.cmd_sheet_edge(true);
                    }
                });
            }
            Tab::Evaluate => {
                theme::command_group(ui, "Analyze", |ui| {
                    if theme::command_button(ui, Icon::Mass, "Mass Properties", None).clicked() {
                        self.windows.mass = true;
                    }
                    if theme::command_button(ui, Icon::Check, "Check Design (DFM)", None).clicked() {
                        self.open_dfm();
                    }
                    if theme::command_button(ui, Icon::Measure, "Measure", None).clicked() {
                        self.measure = Some(Vec::new());
                    }
                    let on = self.doc.section.as_ref().is_some_and(|v| v.on);
                    if theme::command_button(ui, Icon::Section, "Section View", Some(on)).clicked() {
                        self.toggle_section();
                    }
                });
                theme::group_rule(ui);
                theme::command_group(ui, "Data", |ui| {
                    if theme::command_button(ui, Icon::Equations, "Equations", None).clicked() {
                        self.windows.equations = true;
                    }
                    if theme::command_button(ui, Icon::Properties, "Custom Properties", None).clicked() {
                        self.windows.properties = true;
                    }
                    if theme::command_button(ui, Icon::Configuration, "Configuration Table", None).clicked() {
                        self.cfg.table = true;
                    }
                });
            }
        });
    }

    // ----- UI: left panel ---------------------------------------------------------------

    fn feature_tree(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal(|ui| {
            let pal = Palette::of(ui);
            let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::hover());
            theme::paint_icon(ui.painter(), r, Icon::Part, pal.text, pal.accent);
            ui.label(RichText::new(self.part_name()).size(15.0).strong());
        });
        if self.doc.configurations.len() > 1 {
            let pal = Palette::of(ui);
            ui.label(
                RichText::new(format!("Configuration: {}", self.doc.active_configuration_name()))
                    .size(12.0)
                    .color(pal.text_weak),
            );
        }
        ui.add_space(6.0);
        let mat = self
            .doc
            .material
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "Material <not specified>".into());
        if theme::tree_row(ui, Icon::Material, &mat, RowLook::default())
            .on_hover_text("Material: click to change")
            .clicked()
        {
            self.windows.properties = true;
        }
        for p in [PlaneRef::Front, PlaneRef::Top, PlaneRef::Right] {
            let sel = self.selection == Selection::Plane(p);
            let r =
                theme::tree_row(ui, Icon::Plane, &p.label(), RowLook { selected: sel, ..Default::default() });
            if r.clicked() {
                self.selection = Selection::Plane(p);
                if matches!(self.editor, Some(Editor::PickPlane(_))) {
                    self.plane_picked(p);
                }
            }
            r.context_menu(|ui| {
                if ui.button("Sketch").clicked() {
                    ui.close_menu();
                    self.start_sketch(p);
                }
                if ui.button("Normal To").clicked() {
                    ui.close_menu();
                    if let Some(f) = p.standard_frame() {
                        self.camera.normal_to(&f);
                    }
                }
            });
        }
        theme::tree_row(ui, Icon::Origin, "Origin", RowLook::default());
        // A part of several bodies lists them (see docs/re/multibody.md).
        let bodies = self.state.body_names.clone();
        if bodies.len() > 1 {
            let names: HashMap<u32, String> =
                self.doc.features.iter().map(|f| (f.id, f.name.clone())).collect();
            egui::CollapsingHeader::new(format!("Solid Bodies({})", bodies.len()))
                .id_salt("solid-bodies")
                .show(ui, |ui| {
                    for b in &bodies {
                        theme::tree_row(
                            ui,
                            Icon::Bodies,
                            &body_label(&bodies, &names, *b),
                            RowLook::default(),
                        );
                    }
                });
        }
        ui.add_space(4.0);
        theme::section_label(ui, "History");

        let rollback = self.doc.rollback.unwrap_or(usize::MAX);
        let mut action: Option<(u32, &'static str)> = None;
        let features: Vec<(usize, u32, String, bool, Icon)> = self
            .doc
            .features
            .iter()
            .enumerate()
            .map(|(i, f)| (i, f.id, f.name.clone(), f.suppressed, icon(&f.kind)))
            .collect();
        for (i, id, name, suppressed, ic) in features {
            if i == rollback {
                rollback_bar(ui);
            }
            let rolled = i >= rollback;
            let err = self.state.errors.get(&id).cloned();
            if let Some((rid, buf)) = &mut self.rename {
                if *rid == id {
                    let r = ui.text_edit_singleline(buf);
                    if r.lost_focus() {
                        let (rid, buf) = (*rid, std::mem::take(buf));
                        self.rename = None;
                        if !buf.trim().is_empty() {
                            if let Some(f) = self.doc.feature_mut(rid) {
                                f.name = buf.trim().to_string();
                            }
                        }
                    } else {
                        r.request_focus();
                    }
                    continue;
                }
            }
            let look = RowLook {
                selected: self.selection == Selection::Feature(id),
                dimmed: suppressed || rolled,
                error: err.is_some(),
                indent: 0,
            };
            let r = theme::tree_row(ui, ic, &name, look);
            let r = match &err {
                Some(e) => r.on_hover_text(e.message()),
                None => r,
            };
            // Migration and provenance notes.
            let r = match self.doc.feature(id).and_then(|f| f.note.clone()) {
                Some(n) => r.on_hover_text(n),
                None => r,
            };
            if r.clicked() {
                self.selection = Selection::Feature(id);
                if matches!(self.editor, Some(Editor::PickPlane(_))) {
                    if let Some(FeatureKind::Plane(_)) = self.doc.feature(id).map(|f| &f.kind) {
                        self.plane_picked(PlaneRef::Feature(id));
                    }
                }
            }
            if r.double_clicked() {
                action = Some((id, "edit"));
            }
            r.context_menu(|ui| {
                let is_sketch = self.doc.sketch(id).is_some();
                if ui.button(if is_sketch { "Edit Sketch" } else { "Edit Feature" }).clicked() {
                    action = Some((id, "edit"));
                    ui.close_menu();
                }
                if ui.button(if suppressed { "Unsuppress" } else { "Suppress" }).clicked() {
                    action = Some((id, "suppress"));
                    ui.close_menu();
                }
                if ui.button("Rename").clicked() {
                    action = Some((id, "rename"));
                    ui.close_menu();
                }
                if ui
                    .button("Configure Feature")
                    .on_hover_text("Vary its suppression and dimensions by configuration")
                    .clicked()
                {
                    action = Some((id, "configure"));
                    ui.close_menu();
                }
                if ui.button("Roll Back to Here").clicked() {
                    action = Some((id, "rollback"));
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Delete").clicked() {
                    action = Some((id, "delete"));
                    ui.close_menu();
                }
            });
        }
        if rollback <= self.doc.features.len() && self.doc.rollback.is_some() {
            if rollback == self.doc.features.len() {
                rollback_bar(ui);
            }
            ui.add_space(4.0);
            if ui.button("Roll to End").clicked() {
                self.doc.rollback = None;
                self.rebuild();
            }
        }

        if let Some((id, what)) = action {
            match what {
                "edit" => {
                    let before = self.doc.clone();
                    self.open_editor(id, before, false);
                }
                "suppress" => {
                    if let Some(f) = self.doc.feature_mut(id) {
                        f.suppressed = !f.suppressed;
                    }
                    self.rebuild();
                }
                "rename" => {
                    let name = self.doc.feature(id).map(|f| f.name.clone()).unwrap_or_default();
                    self.rename = Some((id, name));
                }
                "configure" => self.configure_feature(id),
                "rollback" => {
                    self.doc.rollback = self.doc.index_of(id);
                    self.rebuild();
                }
                "delete" => {
                    self.selection = Selection::Feature(id);
                    self.delete_selected_feature();
                }
                _ => {}
            }
        }

        if !self.state.variable_errors.is_empty() {
            ui.separator();
            for (n, e) in &self.state.variable_errors {
                ui.colored_label(Color32::from_rgb(200, 30, 30), format!("Equation '{n}': {e}"));
            }
        }
    }

    fn dim_field(
        ui: &mut egui::Ui,
        label: &str,
        dim: &mut Dim,
        buf: &mut String,
        vars: &std::collections::BTreeMap<String, f64>,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(label);
            let r = ui.add(egui::TextEdit::singleline(buf).desired_width(110.0));
            if r.changed() {
                let d = Dim::parse(buf);
                if d.eval(vars).is_ok() {
                    *dim = d;
                    changed = true;
                }
            }
            match Dim::parse(buf).eval(vars) {
                Ok(v) if matches!(Dim::parse(buf), Dim::Expr(_)) => {
                    ui.weak(format!("= {}", sketcher::format_num(v)));
                }
                Err(e) => {
                    ui.colored_label(Color32::from_rgb(200, 30, 30), "!").on_hover_text(e.to_string());
                }
                _ => {}
            }
        });
        changed
    }

    fn property_manager(&mut self, ui: &mut egui::Ui) {
        let sel_plane = self.selected_plane();
        let sel_point = self.face_click.map(|(_, p)| PointRef::Model(p));
        let body_names = self.state.body_names.clone();
        let Some(editor) = &mut self.editor else { return };
        match editor {
            Editor::PickPlane(purpose) => {
                let sketch = *purpose == PlanePurpose::Sketch;
                panel_title(
                    ui,
                    if sketch { Icon::Sketch } else { Icon::Plane },
                    if sketch { "Sketch" } else { "Plane" },
                );
                ui.label("Select a plane in the tree or a planar face in the graphics area.");
                ui.add_space(4.0);
                let mut picked = None;
                for p in [PlaneRef::Front, PlaneRef::Top, PlaneRef::Right] {
                    if ui.button(p.label()).clicked() {
                        picked = Some(p);
                    }
                }
                ui.add_space(4.0);
                if theme::secondary_button(ui, "Cancel").clicked() {
                    self.editor = None;
                }
                if let Some(p) = picked {
                    self.plane_picked(p);
                }
            }
            Editor::Feature { id, bufs, .. } => {
                let id = *id;
                let vars = self.state.variables.clone();
                let sketch_names: HashMap<u32, String> =
                    self.doc.features.iter().map(|f| (f.id, f.name.clone())).collect();
                // Line entities of a revolve's sketch, offered as axis choices.
                let axis_options: Vec<(usize, String)> = match self.doc.feature(id).map(|f| &f.kind) {
                    Some(FeatureKind::Revolve(r)) => self
                        .doc
                        .sketch(r.sketch)
                        .map(|sf| {
                            sf.sketch
                                .entities
                                .iter()
                                .enumerate()
                                .filter(|(_, e)| e.is_line())
                                .map(|(i, e)| {
                                    (
                                        i,
                                        format!(
                                            "Line {}{}",
                                            i + 1,
                                            if e.construction { " (centerline)" } else { "" }
                                        ),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                // How many holes or bosses the feature's sketch places.
                let hole_points = match self.doc.feature(id).map(|f| &f.kind) {
                    Some(FeatureKind::Hole(h)) => {
                        self.doc.sketch(h.sketch).map_or(0, |s| hole::positions(&s.sketch).len())
                    }
                    Some(FeatureKind::FastenerBoss(b)) => {
                        self.doc.sketch(b.sketch).map_or(0, |s| hole::positions(&s.sketch).len())
                    }
                    Some(FeatureKind::SnapHook(h)) => {
                        self.doc.sketch(h.sketch).map_or(0, |s| hole::positions(&s.sketch).len())
                    }
                    _ => 0,
                };
                // The part's material, which a snap hook's strain is checked against.
                let part_material = self.doc.material.clone();
                let mut edit_positions = false;
                // The part's sheet-metal parameters, which the Base Flange panel edits.
                let mut sheet_params = self.doc.sheet_metal.clone();
                let sheet_info = sheet_metal::SheetInfo {
                    sheet: self.doc.sheet(&vars).ok(),
                    min_radius: self
                        .doc
                        .sheet(&vars)
                        .ok()
                        .and_then(|s| self.doc.min_bend_radius(s.thickness)),
                };
                let sheet_open = match self.doc.feature(id).map(|f| &f.kind) {
                    Some(FeatureKind::BaseFlange(b)) => self.doc.sketch(b.sketch).is_some_and(|s| {
                        anvil_model::thin::chains(&s.sketch).is_ok_and(|c| c.iter().any(|c| !c.closed))
                    }),
                    _ => false,
                };
                let pick = self.pick_body.as_ref().map(|p| (&p.solid, p.edges.as_slice()));
                let vui = &mut self.variable_ui;
                let Some(f) = self.doc.feature_mut(id) else {
                    self.editor = None;
                    return;
                };
                panel_title(ui, icon(&f.kind), &f.name);
                let mut changed = false;
                match &mut f.kind {
                    FeatureKind::Extrude(e) => {
                        ui.label(format!(
                            "Sketch: {}",
                            sketch_names.get(&e.sketch).cloned().unwrap_or_default()
                        ));
                        changed |= op_combo(ui, &mut e.op);
                        changed |= end_editor(
                            ui,
                            "Direction 1",
                            &mut e.end,
                            &mut e.depth,
                            &mut e.target,
                            &EndCondition::ALL,
                            bufs,
                            "depth",
                            &vars,
                            sel_plane,
                            sel_point,
                        );
                        changed |= ui.checkbox(&mut e.reverse, "Reverse direction").changed();
                        changed |= draft_editor(ui, &mut e.draft, bufs, "draft", &vars);
                        if !e.end.two_sided() {
                            let mut on = e.direction2.is_some();
                            if ui.checkbox(&mut on, "Direction 2").changed() {
                                e.direction2 = on.then_some(EndSpec {
                                    end: EndCondition::Blind,
                                    depth: Dim::Value(10.0),
                                    target: None,
                                    draft: None,
                                });
                                changed = true;
                            }
                            if let Some(d2) = &mut e.direction2 {
                                changed |= end_editor(
                                    ui,
                                    "Direction 2",
                                    &mut d2.end,
                                    &mut d2.depth,
                                    &mut d2.target,
                                    &EndCondition::SECOND,
                                    bufs,
                                    "depth2",
                                    &vars,
                                    sel_plane,
                                    sel_point,
                                );
                                changed |= draft_editor(ui, &mut d2.draft, bufs, "draft2", &vars);
                            }
                        }
                        changed |= thin_editor(ui, &mut e.thin, bufs, &vars, true);
                        let mut from = e.start_offset.is_some();
                        if ui.checkbox(&mut from, "Start offset from the sketch").changed() {
                            e.start_offset = from.then_some(Dim::Value(5.0));
                            changed = true;
                        }
                        if let Some(d) = &mut e.start_offset {
                            changed |= dim_edit(ui, "Offset (mm)", d, bufs, "start", &vars);
                            changed |= ui.checkbox(&mut e.start_flip, "Offset the other way").changed();
                        }
                        if e.op == BodyOp::Cut {
                            changed |= ui.checkbox(&mut e.flip_side, "Flip side to cut").changed();
                        }
                    }
                    FeatureKind::Revolve(r) => {
                        ui.label(format!(
                            "Sketch: {}",
                            sketch_names.get(&r.sketch).cloned().unwrap_or_default()
                        ));
                        changed |= Self::dim_field(
                            ui,
                            "Angle (deg)",
                            &mut r.angle,
                            bufs.entry("angle").or_default(),
                            &vars,
                        );
                        egui::ComboBox::from_label("Operation")
                            .selected_text(if r.op == BodyOp::Boss { "Boss" } else { "Cut" })
                            .show_ui(ui, |ui| {
                                changed |= ui.selectable_value(&mut r.op, BodyOp::Boss, "Boss").changed();
                                changed |= ui.selectable_value(&mut r.op, BodyOp::Cut, "Cut").changed();
                            });
                        let label = |e: &usize| {
                            axis_options
                                .iter()
                                .find(|(i, _)| i == e)
                                .map(|(_, l)| l.clone())
                                .unwrap_or_else(|| "<missing>".into())
                        };
                        egui::ComboBox::from_label("Axis").selected_text(label(&r.axis)).show_ui(ui, |ui| {
                            for (e, l) in &axis_options {
                                changed |= ui.selectable_value(&mut r.axis, *e, l).changed();
                            }
                        });
                        let kinds = ["One direction", "Mid plane", "Two directions"];
                        let cur = match r.kind {
                            RevolveKind::OneDirection => 0,
                            RevolveKind::MidPlane => 1,
                            RevolveKind::TwoDirection { .. } => 2,
                        };
                        egui::ComboBox::from_label("Revolve type").selected_text(kinds[cur]).show_ui(
                            ui,
                            |ui| {
                                for (i, k) in kinds.iter().enumerate() {
                                    if ui.selectable_label(cur == i, *k).clicked() && cur != i {
                                        r.kind = match i {
                                            0 => RevolveKind::OneDirection,
                                            1 => RevolveKind::MidPlane,
                                            _ => RevolveKind::TwoDirection { angle2: Dim::Value(90.0) },
                                        };
                                        changed = true;
                                    }
                                }
                            },
                        );
                        if let RevolveKind::TwoDirection { angle2 } = &mut r.kind {
                            changed |= dim_edit(ui, "Direction 2 angle (deg)", angle2, bufs, "angle2", &vars);
                        }
                        changed |= ui.checkbox(&mut r.reverse, "Reverse direction").changed();
                        changed |= thin_editor(ui, &mut r.thin, bufs, &vars, false);
                    }
                    FeatureKind::Plane(p) => {
                        ui.label(format!("Base: {}", p.base.label()));
                        changed |= Self::dim_field(
                            ui,
                            "Offset (mm)",
                            &mut p.offset,
                            bufs.entry("offset").or_default(),
                            &vars,
                        );
                        changed |= ui.checkbox(&mut p.flip, "Flip offset").changed();
                    }
                    FeatureKind::LinearPattern(p) => {
                        let names: Vec<String> =
                            p.features.iter().filter_map(|i| sketch_names.get(i).cloned()).collect();
                        ui.label(format!("Features: {}", names.join(", ")));
                        egui::ComboBox::from_label("Direction").selected_text(p.direction.label()).show_ui(
                            ui,
                            |ui| {
                                for a in [Axis::X, Axis::Y, Axis::Z] {
                                    changed |=
                                        ui.selectable_value(&mut p.direction, a, format!("{a:?}")).changed();
                                }
                            },
                        );
                        changed |= Self::dim_field(
                            ui,
                            "Spacing (mm)",
                            &mut p.spacing,
                            bufs.entry("spacing").or_default(),
                            &vars,
                        );
                        changed |= Self::dim_field(
                            ui,
                            "Instances",
                            &mut p.count,
                            bufs.entry("count").or_default(),
                            &vars,
                        );
                        changed |= ui.checkbox(&mut p.reverse, "Reverse direction").changed();
                        let mut two = p.direction2.is_some();
                        if ui.checkbox(&mut two, "Direction 2").changed() {
                            p.direction2 = two.then_some(PatternDirection {
                                direction: Axis::Y,
                                spacing: Dim::Value(20.0),
                                count: Dim::Value(2.0),
                                reverse: false,
                            });
                            changed = true;
                        }
                        if let Some(d2) = &mut p.direction2 {
                            egui::ComboBox::from_label("Direction 2 axis")
                                .selected_text(d2.direction.label())
                                .show_ui(ui, |ui| {
                                    for a in [Axis::X, Axis::Y, Axis::Z] {
                                        changed |= ui
                                            .selectable_value(&mut d2.direction, a, format!("{a:?}"))
                                            .changed();
                                    }
                                });
                            changed |=
                                dim_edit(ui, "Spacing 2 (mm)", &mut d2.spacing, bufs, "spacing2", &vars);
                            changed |= dim_edit(ui, "Instances 2", &mut d2.count, bufs, "count2", &vars);
                            changed |= ui.checkbox(&mut d2.reverse, "Reverse Direction 2").changed();
                            changed |= ui.checkbox(&mut p.seed_only, "Pattern seed only").changed();
                        }
                    }
                    FeatureKind::CircularPattern(p) => {
                        let names: Vec<String> =
                            p.features.iter().filter_map(|i| sketch_names.get(i).cloned()).collect();
                        ui.label(format!("Features: {}", names.join(", ")));
                        egui::ComboBox::from_label("Axis").selected_text(p.axis.label()).show_ui(ui, |ui| {
                            for a in [Axis::X, Axis::Y, Axis::Z] {
                                changed |= ui.selectable_value(&mut p.axis, a, format!("{a:?}")).changed();
                            }
                        });
                        changed |= Self::dim_field(
                            ui,
                            "Total angle (deg)",
                            &mut p.total_angle,
                            bufs.entry("angle").or_default(),
                            &vars,
                        );
                        changed |= Self::dim_field(
                            ui,
                            "Instances",
                            &mut p.count,
                            bufs.entry("count").or_default(),
                            &vars,
                        );
                        changed |= ui
                            .checkbox(&mut p.equal_spacing, "Equal spacing (the angle is the total)")
                            .changed();
                        changed |= ui.checkbox(&mut p.reverse, "Reverse direction").changed();
                        let mut two = p.direction2.is_some();
                        if ui.checkbox(&mut two, "Direction 2 (symmetric)").changed() {
                            p.direction2 = two.then_some(CircularDirection2 {
                                symmetric: true,
                                angle: Dim::Value(360.0),
                                count: Dim::Value(2.0),
                                equal_spacing: true,
                            });
                            changed = true;
                        }
                    }
                    FeatureKind::ImportedBody(ib) => {
                        ui.label(format!("Geometry imported from {}.", ib.source));
                        if !ib.replaces.is_empty() {
                            ui.label(format!("Stands in for: {}", ib.replaces.join(", ")));
                        }
                        ui.label(format!("{} faces", ib.faces.len()));
                        ui.weak("Features above it are parametric; this body is fixed geometry.");
                    }
                    FeatureKind::Fillet(fl) => {
                        let current = fl.profile.label();
                        egui::ComboBox::from_label("Profile").selected_text(current).show_ui(ui, |ui| {
                            for (i, label) in FilletProfile::LABELS.iter().enumerate() {
                                if ui.selectable_label(current == *label, *label).clicked()
                                    && current != *label
                                {
                                    fl.profile = match i {
                                        0 => FilletProfile::Circular,
                                        1 => FilletProfile::ConicRho { rho: Dim::Value(0.5) },
                                        2 => FilletProfile::ConicRadius { radius: Dim::Value(1.0) },
                                        _ => FilletProfile::CurvatureContinuous,
                                    };
                                    changed = true;
                                }
                            }
                        });
                        changed |= Self::dim_field(
                            ui,
                            "Radius (mm)",
                            &mut fl.radius,
                            bufs.entry("radius").or_default(),
                            &vars,
                        );
                        match &mut fl.profile {
                            FilletProfile::ConicRho { rho } => {
                                changed |= Self::dim_field(
                                    ui,
                                    "Rho (0.5 to 0.95)",
                                    rho,
                                    bufs.entry("rho").or_default(),
                                    &vars,
                                );
                            }
                            FilletProfile::ConicRadius { radius } => {
                                changed |= Self::dim_field(
                                    ui,
                                    "Shoulder radius (mm)",
                                    radius,
                                    bufs.entry("conic").or_default(),
                                    &vars,
                                );
                            }
                            _ => {}
                        }
                        changed |= ui
                            .checkbox(&mut fl.tangent_propagation, "Tangent propagation")
                            .on_hover_text("Also blend the edges that run smoothly on from the selected ones (on the exact kernel)")
                            .changed();
                        ui.label(format!("{} edge(s) selected.", fl.edges.len()));
                        ui.weak("Click edges in the graphics area to add or remove them.");
                        if !fl.edges.is_empty() && ui.button("Clear selection").clicked() {
                            fl.edges.clear();
                            changed = true;
                        }
                        ui.separator();
                        changed |= variable_size::editor(
                            ui,
                            vui,
                            id,
                            &mut fl.variable,
                            &fl.edges,
                            &fl.radius,
                            "radius",
                            pick,
                            &vars,
                        );
                    }
                    FeatureKind::Chamfer(ch) => {
                        let current = ch.kind.label();
                        egui::ComboBox::from_label("Type").selected_text(current).show_ui(ui, |ui| {
                            for (i, label) in ChamferKind::LABELS.iter().enumerate() {
                                if ui.selectable_label(current == *label, *label).clicked()
                                    && current != *label
                                {
                                    ch.kind = match i {
                                        0 => ChamferKind::EqualDistance,
                                        1 => ChamferKind::AngleDistance {
                                            angle: Dim::Value(45.0),
                                            flip: false,
                                        },
                                        _ => ChamferKind::OffsetFace,
                                    };
                                    changed = true;
                                }
                            }
                        });
                        changed |= Self::dim_field(
                            ui,
                            "Distance (mm)",
                            &mut ch.distance,
                            bufs.entry("distance").or_default(),
                            &vars,
                        );
                        if let ChamferKind::AngleDistance { angle, flip } = &mut ch.kind {
                            changed |= Self::dim_field(
                                ui,
                                "Angle (degrees)",
                                angle,
                                bufs.entry("angle").or_default(),
                                &vars,
                            );
                            changed |= ui.checkbox(flip, "Measure along the other face").changed();
                        }
                        changed |= ui
                            .checkbox(&mut ch.tangent_propagation, "Tangent propagation")
                            .on_hover_text("Also blend the edges that run smoothly on from the selected ones (on the exact kernel)")
                            .changed();
                        ui.label(format!("{} edge(s) selected.", ch.edges.len()));
                        ui.weak("Click edges in the graphics area to add or remove them.");
                        if !ch.edges.is_empty() && ui.button("Clear selection").clicked() {
                            ch.edges.clear();
                            changed = true;
                        }
                        ui.separator();
                        if matches!(ch.kind, ChamferKind::AngleDistance { .. }) {
                            // An angle chamfer keeps one distance (docs/re/variable-size-blends.md).
                            if ch.variable.take().is_some() {
                                changed = true;
                            }
                            ui.weak("Variable size is not available for angle-and-distance chamfers.");
                        } else {
                            changed |= variable_size::editor(
                                ui,
                                vui,
                                id,
                                &mut ch.variable,
                                &ch.edges,
                                &ch.distance,
                                "distance",
                                pick,
                                &vars,
                            );
                        }
                    }
                    FeatureKind::Shell(sh) => {
                        changed |= Self::dim_field(
                            ui,
                            "Thickness (mm)",
                            &mut sh.thickness,
                            bufs.entry("thickness").or_default(),
                            &vars,
                        );
                        ui.label(format!("{} face(s) to remove.", sh.remove.len()));
                        ui.weak("Click faces to open them; leave none for a closed hollow part.");
                        if !sh.remove.is_empty() && ui.button("Clear selection").clicked() {
                            sh.remove.clear();
                            changed = true;
                        }
                    }
                    FeatureKind::Hole(h) => {
                        changed |= hole_editor(ui, h, bufs, &vars, hole_points, &mut edit_positions);
                    }
                    FeatureKind::FastenerBoss(b) => {
                        changed |=
                            boss_editor(ui, b, bufs, &vars, hole_points, &mut edit_positions, sel_plane);
                    }
                    FeatureKind::SnapHook(h) => {
                        changed |= hook_editor(
                            ui,
                            h,
                            bufs,
                            &vars,
                            hole_points,
                            &mut edit_positions,
                            part_material.as_ref(),
                        );
                    }
                    FeatureKind::Sketch(_) => {}
                    FeatureKind::Mirror(m) => {
                        ui.label(format!("Mirror plane: {}", m.plane.label()));
                        if let Some(p) = sel_plane {
                            if ui.button("Use the selected plane or face").clicked() {
                                m.plane = p;
                                changed = true;
                            }
                        }
                        changed |= ui.checkbox(&mut m.bodies, "Mirror the whole body").changed();
                        if !m.bodies {
                            let names: Vec<String> =
                                m.features.iter().filter_map(|i| sketch_names.get(i).cloned()).collect();
                            ui.label(format!("Features: {}", names.join(", ")));
                        }
                    }
                    FeatureKind::Sweep(sw) => {
                        ui.label(format!(
                            "Profile: {}",
                            sw.profile
                                .and_then(|p| sketch_names.get(&p).cloned())
                                .unwrap_or_else(|| "round".into())
                        ));
                        ui.label(format!(
                            "Path: {}",
                            sketch_names.get(&sw.path).cloned().unwrap_or_default()
                        ));
                        changed |= op_combo(ui, &mut sw.op);
                        egui::ComboBox::from_label("Direction").selected_text(sw.direction.label()).show_ui(
                            ui,
                            |ui| {
                                for d in SweepDirection::ALL {
                                    changed |= ui.selectable_value(&mut sw.direction, d, d.label()).changed();
                                }
                            },
                        );
                        let mut round = sw.diameter.is_some();
                        if ui.checkbox(&mut round, "Round profile").changed() {
                            sw.diameter = round.then_some(Dim::Value(5.0));
                            changed = true;
                        }
                        if let Some(d) = &mut sw.diameter {
                            changed |= dim_edit(ui, "Diameter (mm)", d, bufs, "diameter", &vars);
                        }
                        changed |= thin_editor(ui, &mut sw.thin, bufs, &vars, false);
                    }
                    FeatureKind::Draft(d) => {
                        ui.label(format!("Neutral plane: {}", d.neutral.label()));
                        if let Some(p) = sel_plane {
                            if ui.button("Use the selected plane or face").clicked() {
                                d.neutral = p;
                                changed = true;
                            }
                        }
                        changed |= dim_edit(ui, "Angle (deg)", &mut d.angle, bufs, "angle", &vars);
                        changed |= ui.checkbox(&mut d.reverse, "Reverse direction").changed();
                        egui::ComboBox::from_label("Propagation")
                            .selected_text(format!("{:?}", d.propagation))
                            .show_ui(ui, |ui| {
                                for p in [
                                    Propagation::None,
                                    Propagation::Outer,
                                    Propagation::Inner,
                                    Propagation::All,
                                ] {
                                    changed |= ui
                                        .selectable_value(&mut d.propagation, p, format!("{p:?}"))
                                        .changed();
                                }
                            });
                        ui.label(format!("{} face(s) to draft.", d.faces.len()));
                        ui.weak("Click faces in the graphics area to add or remove them.");
                    }
                    FeatureKind::LipGroove(l) => {
                        changed |= lip_groove_editor(ui, l, bufs, &vars);
                    }
                    FeatureKind::Rib(r) => {
                        ui.label(format!(
                            "Sketch: {}",
                            sketch_names.get(&r.sketch).cloned().unwrap_or_default()
                        ));
                        changed |= dim_edit(ui, "Thickness (mm)", &mut r.thickness, bufs, "thickness", &vars);
                        egui::ComboBox::from_label("Thickness on")
                            .selected_text(format!("{:?}", r.sides))
                            .show_ui(ui, |ui| {
                                for x in [RibSides::Both, RibSides::First, RibSides::Second] {
                                    changed |=
                                        ui.selectable_value(&mut r.sides, x, format!("{x:?}")).changed();
                                }
                            });
                        changed |=
                            ui.checkbox(&mut r.normal_to_sketch, "Run along the sketch normal").changed();
                        changed |= ui.checkbox(&mut r.flip, "Flip material side").changed();
                        changed |= ui.checkbox(&mut r.natural, "Natural (carry arcs round)").changed();
                    }
                    FeatureKind::Combine(c) => {
                        egui::ComboBox::from_label("Operation").selected_text(format!("{:?}", c.op)).show_ui(
                            ui,
                            |ui| {
                                for o in [CombineOp::Add, CombineOp::Subtract, CombineOp::Common] {
                                    changed |= ui.selectable_value(&mut c.op, o, format!("{o:?}")).changed();
                                }
                            },
                        );
                        if c.op == CombineOp::Subtract {
                            let label = c
                                .main
                                .map(|b| body_label(&body_names, &sketch_names, b))
                                .unwrap_or_else(|| "first chosen".into());
                            egui::ComboBox::from_label("Main body").selected_text(label).show_ui(ui, |ui| {
                                for b in &body_names {
                                    changed |= ui
                                        .selectable_value(
                                            &mut c.main,
                                            Some(*b),
                                            body_label(&body_names, &sketch_names, *b),
                                        )
                                        .changed();
                                }
                            });
                        }
                        changed |= body_checks(ui, &mut c.bodies, &body_names, &sketch_names, false);
                    }
                    FeatureKind::MoveCopy(m) => {
                        changed |= body_checks(ui, &mut m.bodies, &body_names, &sketch_names, true);
                        ui.horizontal(|ui| {
                            ui.label("Copies (0 moves)");
                            changed |= ui.add(egui::DragValue::new(&mut m.copies).range(0..=1000)).changed();
                        });
                        for (i, (k1, k2)) in
                            [("tx", "rx"), ("ty", "ry"), ("tz", "rz")].into_iter().enumerate()
                        {
                            let axis = ["X", "Y", "Z"][i];
                            changed |= dim_edit(
                                ui,
                                &format!("Move {axis} (mm)"),
                                &mut m.translate[i],
                                bufs,
                                k1,
                                &vars,
                            );
                            changed |= dim_edit(
                                ui,
                                &format!("Turn about {axis} (deg)"),
                                &mut m.rotate[i],
                                bufs,
                                k2,
                                &vars,
                            );
                        }
                    }
                    FeatureKind::DeleteBody(dl) => {
                        changed |=
                            ui.checkbox(&mut dl.keep, "Keep the chosen bodies, delete the rest").changed();
                        changed |= body_checks(ui, &mut dl.bodies, &body_names, &sketch_names, false);
                    }
                    FeatureKind::Split(sp) => {
                        let names: Vec<String> = sp.planes.iter().map(|p| p.label()).collect();
                        ui.label(format!(
                            "Planes: {}",
                            if names.is_empty() { "none".into() } else { names.join(", ") }
                        ));
                        if let Some(p) = sel_plane {
                            if ui.button("Add the selected plane or face").clicked()
                                && !sp.planes.contains(&p)
                            {
                                sp.planes.push(p);
                                changed = true;
                            }
                        }
                        if !sp.planes.is_empty() && ui.button("Clear planes").clicked() {
                            sp.planes.clear();
                            changed = true;
                        }
                        changed |= body_checks(ui, &mut sp.bodies, &body_names, &sketch_names, true);
                    }
                    FeatureKind::Scale(sc) => {
                        egui::ComboBox::from_label("Scale about")
                            .selected_text(format!("{:?}", sc.about))
                            .show_ui(ui, |ui| {
                                for a in [ScaleAbout::Centroid, ScaleAbout::Origin] {
                                    changed |=
                                        ui.selectable_value(&mut sc.about, a, format!("{a:?}")).changed();
                                }
                            });
                        for (i, k) in ["sx", "sy", "sz"].into_iter().enumerate() {
                            changed |= dim_edit(
                                ui,
                                &format!("{} factor", ["X", "Y", "Z"][i]),
                                &mut sc.factors[i],
                                bufs,
                                k,
                                &vars,
                            );
                        }
                        changed |= body_checks(ui, &mut sc.bodies, &body_names, &sketch_names, true);
                    }
                    FeatureKind::Axis(a) => {
                        ui.label(a.kind.label());
                        if let Some(p) = sel_plane {
                            if ui.button("Where the selected plane meets the Front plane").clicked() {
                                a.kind = AxisKind::TwoPlanes(p, PlaneRef::Front);
                                changed = true;
                            }
                        }
                        changed |= ui.checkbox(&mut a.reverse, "Reverse direction").changed();
                    }
                    FeatureKind::Point(p) => {
                        ui.label(p.label());
                    }
                    FeatureKind::CoordSys(c) => {
                        for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(format!("Origin {axis} (mm)"));
                                changed |=
                                    ui.add(egui::DragValue::new(&mut c.position[i]).speed(0.5)).changed();
                            });
                        }
                        for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(format!("Turn about {axis} (deg)"));
                                changed |=
                                    ui.add(egui::DragValue::new(&mut c.rotation[i]).speed(1.0)).changed();
                            });
                        }
                    }
                    FeatureKind::Loft(l) => {
                        let names: Vec<String> =
                            l.profiles.iter().filter_map(|i| sketch_names.get(i).cloned()).collect();
                        ui.label(format!("Profiles: {}", names.join(", ")));
                        changed |= op_combo(ui, &mut l.op);
                    }
                    FeatureKind::Dome(d) => {
                        changed |= dim_edit(ui, "Height (mm)", &mut d.height, bufs, "height", &vars);
                        changed |= ui.checkbox(&mut d.reverse, "Reverse (cut in)").changed();
                        ui.label(format!("{} face(s) to dome.", d.faces.len()));
                        ui.weak("Click flat round faces to add or remove them.");
                    }
                    FeatureKind::BaseFlange(b) => {
                        ui.label(format!(
                            "Sketch: {}",
                            sketch_names.get(&b.sketch).cloned().unwrap_or_default()
                        ));
                        changed |= sheet_metal::base_flange_panel(
                            ui,
                            b,
                            &mut sheet_params,
                            sheet_open,
                            &sheet_info,
                            bufs,
                            &vars,
                        );
                    }
                    FeatureKind::Flange(fl) => {
                        changed |= sheet_metal::flange_panel(ui, fl, &sheet_info, bufs, &vars);
                    }
                    FeatureKind::Hem(h) => {
                        changed |= sheet_metal::hem_panel(ui, h, &sheet_info, bufs, &vars);
                    }
                    _ => {
                        ui.weak("This feature has no options to edit here yet.");
                    }
                }
                if sheet_params != self.doc.sheet_metal {
                    self.doc.sheet_metal = sheet_params;
                    changed = true;
                }
                if let Some(e) = self.state.errors.get(&id).cloned() {
                    feature_error(ui, &e);
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(2.0);
                let mut close: Option<bool> = None;
                ui.horizontal(|ui| {
                    if theme::primary_button(ui, "OK").clicked() {
                        close = Some(true);
                    }
                    if theme::secondary_button(ui, "Cancel").clicked() {
                        close = Some(false);
                    }
                });
                if changed {
                    self.rebuild();
                }
                if let Some(ok) = close {
                    self.finish_editor(ok);
                } else if edit_positions {
                    // Keep the hole and open its sketch to move or add points.
                    let sketch = match self.doc.feature(id).map(|f| &f.kind) {
                        Some(FeatureKind::Hole(h)) => Some(h.sketch),
                        Some(FeatureKind::FastenerBoss(b)) => Some(b.sketch),
                        Some(FeatureKind::SnapHook(h)) => Some(h.sketch),
                        _ => None,
                    };
                    self.finish_editor(true);
                    if let Some(sk) = sketch {
                        self.edit_sketch(sk);
                    }
                }
            }
        }
    }

    /// Closes the feature's property panel: OK keeps the edit, Cancel restores the model.
    fn finish_editor(&mut self, ok: bool) {
        if let Some(Editor::Feature { id, before, is_new, .. }) = self.editor.take() {
            if !ok {
                self.doc = *before;
                if is_new {
                    self.selection = Selection::None;
                }
            } else if is_new {
                self.rename_switched_lip_groove(id);
            }
        }
        self.rebuild();
    }

    /// A new lip switched to a groove in its editor (or the other way) takes the other
    /// kind's default name, so the tree does not call a groove "Lip1".
    fn rename_switched_lip_groove(&mut self, id: u32) {
        let Some(f) = self.doc.feature(id) else { return };
        let FeatureKind::LipGroove(_) = &f.kind else { return };
        let prefix = f.kind.name_prefix();
        let default = ["Lip", "Groove"].iter().any(|p| {
            f.name.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        if !default || f.name.starts_with(prefix) {
            return;
        }
        let taken = |n: &str| self.doc.features.iter().any(|f| f.name == n);
        let Some(name) =
            (1..=self.doc.features.len() + 1).map(|i| format!("{prefix}{i}")).find(|n| !taken(n))
        else {
            return;
        };
        if let Some(f) = self.doc.feature_mut(id) {
            f.name = name;
        }
    }

    fn sketch_manager(&mut self, ui: &mut egui::Ui) {
        let Some(s) = &mut self.sketch else { return };
        let name = self.doc.feature(s.feature).map(|f| f.name.clone()).unwrap_or_default();
        let Some(sf) = self.doc.sketch_mut(s.feature) else {
            self.sketch = None;
            return;
        };
        let pal = Palette::of(ui);
        panel_title(ui, Icon::Sketch, &name);
        let color = if !s.status.solved {
            pal.text_weak
        } else if s.status.failed() {
            pal.error
        } else if s.status.fully_defined() {
            pal.text
        } else {
            pal.select
        };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 16.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, color);
            ui.colored_label(color, s.status.status_text());
        });
        ui.add_space(4.0);
        theme::section_label(ui, &format!("Tool: {}", s.tool.label()));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            for t in SKETCH_TOOLS {
                if theme::icon_button(ui, tool_icon(t), t.label(), t.label(), Some(s.tool == t)).clicked() {
                    s.set_tool(t);
                }
            }
        });
        if s.options_ui(ui, sf, &mut self.status) {
            s.status = sf.sketch.solve();
        }
        ui.separator();

        let mut solve = false;

        // A new dimension that over-defines the sketch: ask what to do with it.
        if let Some(ci) = s.over_define {
            let what = sf.sketch.constraints.get(ci).map_or("dimension", |c| c.label());
            ui.label(RichText::new("Over-defining dimension").strong().color(Color32::from_rgb(200, 30, 30)));
            ui.label(format!(
                "This {} is already set by the sketch's other dimensions and relations.",
                what.to_lowercase()
            ));
            let mut choice = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Make Reference").clicked() {
                    choice = Some(OverDefine::Reference);
                }
                if ui.button("Keep Driving").clicked() {
                    choice = Some(OverDefine::Driving);
                }
                if ui.button("Cancel Dimension").clicked() {
                    choice = Some(OverDefine::Cancel);
                }
            });
            ui.weak("A reference dimension shows the size in parentheses and follows the geometry.");
            if let Some(c) = choice {
                s.resolve_over_define(sf, c);
            }
            ui.separator();
        }

        // Dimension editor.
        if let Some((ci, text)) = &mut s.dim_edit {
            let ci = *ci;
            if let Some(c) = sf.sketch.constraints.get(ci).copied() {
                ui.label(RichText::new(format!("Modify {}", c.label())).strong());
                if sf.sketch.is_reference(ci) {
                    let v = c.value().map(|v| sketcher::dimension_text(&c, v)).unwrap_or_default();
                    ui.label(format!("Reference dimension: ({v})"));
                    ui.weak("A reference dimension follows the geometry and cannot be edited.");
                    if ui.button("Make Driving").clicked() {
                        if anvil_sketch::dimension::over_defines(&sf.sketch, ci) {
                            self.status = "That dimension would over-define the sketch.".into();
                        } else {
                            sf.sketch.set_reference(ci, false);
                            solve = true;
                        }
                    }
                } else {
                    let r = ui.add(
                        egui::TextEdit::singleline(text)
                            .desired_width(140.0)
                            .hint_text("value, or =expression"),
                    );
                    ui.weak("Type a value, arithmetic or units (1in + 2mm, 30deg). Start with = to link an equation.");
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let angle = matches!(
                            c,
                            anvil_sketch::Constraint::Angle { .. }
                                | anvil_sketch::Constraint::RayAngle { .. }
                        );
                        let vars = &self.state.variables;
                        match equations::parse_dimension_input(text, angle, &|n| vars.get(n).copied()) {
                            Ok(input) => {
                                sf.sketch.constraints[ci].set_value(input.value);
                                sf.set_driven(ci, input.equation);
                                solve = true;
                            }
                            Err(e) => {
                                self.status = format!("Invalid dimension: {e}");
                            }
                        }
                    }
                    if ui.button("Make Reference").clicked() {
                        sf.sketch.set_reference(ci, true);
                        sf.set_driven(ci, None);
                        solve = true;
                    }
                }
                ui.separator();
            } else {
                s.dim_edit = None;
            }
        }

        // Relations for the selection.
        let rels = s.available_relations(&sf.sketch);
        if !rels.is_empty() {
            ui.label(RichText::new("Add Relations").strong());
            ui.horizontal_wrapped(|ui| {
                for (name, group) in rels {
                    if ui.button(name).clicked() {
                        for c in group {
                            sf.sketch.add_relation(c);
                        }
                        solve = true;
                    }
                }
            });
        }
        let ents = s.selected_entities();
        if !ents.is_empty() {
            let all_cons = ents.iter().all(|&e| sf.sketch.entities[e].construction);
            let mut cons = all_cons;
            if ui.checkbox(&mut cons, "For construction").changed() {
                for &e in &ents {
                    sf.sketch.entities[e].construction = cons;
                }
            }
        }
        if !s.selection.is_empty() && ui.button("Delete Selected  (Del)").clicked() {
            s.delete_selection(sf);
        }
        ui.separator();

        // Existing relations.
        egui::CollapsingHeader::new(format!("Relations ({})", sf.sketch.constraints.len()))
            .default_open(false)
            .show(ui, |ui| {
                let mut del = None;
                for (ci, c) in sf.sketch.constraints.iter().enumerate() {
                    let bad = s.status.unsatisfied.contains(&ci);
                    ui.horizontal(|ui| {
                        let mut t = RichText::new(match c.value() {
                            Some(v) if sf.sketch.is_reference(ci) => {
                                format!("{} = ({})", c.label(), sketcher::dimension_text(c, v))
                            }
                            Some(v) => format!("{} = {}", c.label(), sketcher::dimension_text(c, v)),
                            None => c.label().to_string(),
                        });
                        if bad {
                            t = t.color(pal.error);
                        }
                        if ui.selectable_label(s.selection.contains(&SkSel::Constraint(ci)), t).clicked() {
                            s.selection = vec![SkSel::Constraint(ci)];
                        }
                        let is_origin =
                            matches!(c, anvil_sketch::Constraint::Fix { p: anvil_sketch::ORIGIN, .. });
                        if !is_origin && ui.small_button("x").clicked() {
                            del = Some(ci);
                        }
                    });
                }
                if let Some(ci) = del {
                    sf.delete_constraint(ci);
                    s.selection.clear();
                    s.dim_edit = None;
                    solve = true;
                }
            });
        if solve {
            s.status = sf.sketch.solve();
        }
        ui.separator();
        let mut exit = false;
        ui.horizontal(|ui| {
            if theme::primary_button(ui, "Exit Sketch").clicked() {
                exit = true;
            }
        });
        ui.weak("Middle-drag: rotate. Ctrl+middle or right-drag: pan. Wheel: zoom. Esc: cancel tool.");
        if exit {
            self.exit_sketch();
        }
    }

    // ----- UI: viewport ---------------------------------------------------------------

    fn viewport(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.view_rect = rect;
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        // Background gradient.
        let mut mesh = egui::Mesh::default();
        let pal = Palette::of(ui);
        let (top, bottom) = (pal.view_top, pal.view_bottom);
        mesh.colored_vertex(rect.left_top(), top);
        mesh.colored_vertex(rect.right_top(), top);
        mesh.colored_vertex(rect.right_bottom(), bottom);
        mesh.colored_vertex(rect.left_bottom(), bottom);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));

        if self.fit_pending && rect.width() > 10.0 {
            let mut b = self.state.body.bounds();
            if b.is_empty() {
                // No body yet (or its first feature failed): fit the sketches, so their
                // curves, and any loose ends marked on them, are in view.
                for f in self.state.frames.values() {
                    b.add(f.origin);
                }
                for f in self.doc.features.iter().filter(|f| !f.suppressed) {
                    let (FeatureKind::Sketch(sf), Some(frame)) = (&f.kind, self.state.frames.get(&f.id))
                    else {
                        continue;
                    };
                    for p in &sf.sketch.points {
                        b.add(frame.to_world(p.pos()));
                    }
                }
            }
            self.camera.fit(&b, rect);
            self.fit_pending = false;
        }
        self.step_3d_mouse(ui.ctx(), rect);

        // Camera navigation.
        let (scroll, mods, middle, secondary_down, delta, pointer_in) = ui.input(|i| {
            (
                i.smooth_scroll_delta.y,
                i.modifiers,
                i.pointer.button_down(egui::PointerButton::Middle),
                i.pointer.button_down(egui::PointerButton::Secondary),
                i.pointer.delta(),
                i.pointer.hover_pos().is_some_and(|p| rect.contains(p)),
            )
        });
        if pointer_in && scroll != 0.0 {
            if let Some(p) = resp.hover_pos() {
                self.camera.zoom_at((-scroll as f64 * 0.0025).exp(), p, rect);
            }
        }
        if resp.dragged_by(egui::PointerButton::Middle)
            || (middle && resp.hovered() && delta != egui::Vec2::ZERO)
        {
            if mods.ctrl {
                self.camera.pan(delta.x as f64, delta.y as f64, rect);
            } else if mods.shift {
                self.camera.zoom_at((delta.y as f64 * 0.01).exp(), rect.center(), rect);
            } else {
                self.camera.orbit(delta.x as f64, delta.y as f64);
            }
        }
        if resp.dragged_by(egui::PointerButton::Secondary) && secondary_down {
            self.camera.pan(delta.x as f64, delta.y as f64, rect);
        }

        // Picking edges or faces for a fillet, chamfer or shell being edited.
        if self.in_assembly() {
            self.assembly_pointer(&resp, rect);
        } else if let (Some((fid, kind)), true) = (self.pick_target(), self.sketch.is_none()) {
            let clicked = resp.clicked_by(egui::PointerButton::Primary);
            match kind {
                PickKind::Edges => {
                    let hit = resp.hover_pos().and_then(|m| self.nearest_edge(m, rect));
                    self.hover_edge = hit;
                    if self.hover_face.is_some() {
                        self.hover_face = None;
                        self.scene_dirty = true;
                    }
                    if let (true, Some(e)) = (clicked, hit) {
                        self.toggle_pick(fid, Some(e), None);
                    }
                }
                PickKind::Faces => {
                    let hit = resp
                        .hover_pos()
                        .and_then(|p| {
                            let (o, d) = self.camera.ray(p, rect);
                            self.pick_body.as_ref()?.solid.raycast(o, d)
                        })
                        .map(|h| h.tag.id);
                    if hit != self.hover_face {
                        self.hover_face = hit;
                        self.scene_dirty = true;
                    }
                    if let (true, Some(f)) = (clicked, hit) {
                        self.toggle_pick(fid, None, Some(f));
                    }
                }
            }
        } else if self.sketch.is_none() {
            self.hover_edge = None;
            let hit = resp.hover_pos().and_then(|p| {
                let (o, d) = self.camera.ray(p, rect);
                self.state.body.raycast(o, d)
            });
            let hover = hit.as_ref().map(|h| h.tag.id);
            if hover != self.hover_face {
                self.hover_face = hover;
                self.scene_dirty = true;
            }
            if let (true, Some(picks)) = (resp.clicked_by(egui::PointerButton::Primary), &self.measure) {
                // Measure picks edges near the pointer, else the face under it.
                let edge = resp.interact_pointer_pos().and_then(|m| self.nearest_edge(m, rect));
                let pick = edge.map(measure::Pick::Edge).or(hover.map(measure::Pick::Face));
                let mut picks = picks.clone();
                match pick {
                    Some(p) => match picks.iter().position(|q| *q == p) {
                        Some(i) => {
                            picks.remove(i);
                        }
                        None => picks.push(p),
                    },
                    None => picks.clear(),
                }
                self.measure = Some(picks);
            }
            if resp.clicked_by(egui::PointerButton::Primary) {
                match hover {
                    Some(f) => {
                        self.selection = Selection::Face(f);
                        self.face_click = hit.map(|h| (f, h.point));
                        if matches!(self.editor, Some(Editor::PickPlane(_))) {
                            if self.state.body.planar_face_frame(f).is_some() {
                                self.plane_picked(PlaneRef::Face(f));
                            } else {
                                self.status = "That face is not planar.".into();
                            }
                        }
                    }
                    None => self.selection = Selection::None,
                }
                self.scene_dirty = true;
            }
            if resp.double_clicked() {
                if let Some(f) = hover {
                    // Double-clicking a face edits the feature that made it.
                    if self.doc.feature(f.feature).is_some() {
                        let before = self.doc.clone();
                        self.open_editor(f.feature, before, false);
                    }
                }
            }
        } else if self.hover_face.is_some() {
            self.hover_face = None;
            self.scene_dirty = true;
        }

        // Upload and draw the model.
        if self.scene_dirty {
            let shell_faces =
                match self.pick_target().and_then(|(id, _)| self.doc.feature(id)).map(|f| &f.kind) {
                    Some(FeatureKind::Shell(s)) => Some(s.remove.clone()),
                    _ => None,
                };
            let dfm_faces = match (self.windows.dfm, &self.dfm.report, self.dfm.focus) {
                (true, Some(r), Some(i)) => r.findings.get(i).map(|f| f.faces.clone()),
                _ => None,
            };
            let selected: Vec<FaceId> = if let Some(s) = &self.asm {
                s.highlighted()
            } else if let Some(faces) = shell_faces {
                faces
            } else if let Some(faces) = dfm_faces {
                faces
            } else {
                match self.selection {
                    Selection::Face(f) => vec![f],
                    Selection::Feature(id) if self.pick_body.is_none() => {
                        self.state.body.face_ids().into_iter().filter(|f| f.feature == id).collect()
                    }
                    _ => vec![],
                }
            };
            let hover = if self.sketch.is_some() { None } else { self.hover_face };
            let failed: Vec<FaceId> = match &self.asm {
                Some(s) => s.failed_faces(),
                None => self.editing_failure().map_or_else(Vec::new, |e| e.faces.clone()),
            };
            let mut colors = crate::theme::scene_colors(ui.ctx());
            if self.asm.as_ref().is_some_and(|s| s.wireframe()) {
                // Edges drawn on the background, not on a body: they need its contrast.
                let c = pal.text_weak;
                colors.edge = [c.r(), c.g(), c.b()].map(|v| f32::from(v) / 255.0);
            }
            let data = SceneData::build(&self.mesh, &self.edges, hover, &selected, &failed, &colors);
            self.renderer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set_scene(data);
            self.scene_dirty = false;
        }
        let mvp = self.camera.mvp(rect);
        let view = self.camera.back;
        let light = self.camera.back * 1.0 + self.camera.up * 0.45 + self.camera.right * 0.25;
        let edges = self.show_edges;
        let cb = self
            .renderer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .callback(rect, mvp, view, light, edges);
        painter.add(cb);

        // Overlays: planes, sketches, edges picked for a fillet or chamfer.
        self.draw_planes(&painter, rect);
        self.draw_model_sketches(&painter, rect);
        self.draw_picked_edges(&painter, rect);
        if let Some(s) = &self.asm {
            let stroke = Stroke::new(3.0_f32, pal.accent);
            for seg in s.highlighted_edges() {
                let (a, b) = (self.camera.project(seg[0], rect), self.camera.project(seg[1], rect));
                painter.line_segment([a, b], stroke);
            }
            self.draw_interference(&painter, rect, &pal);
        }

        // Sketch interaction.
        if let Some(s) = &mut self.sketch {
            if let Some(sf) = self.doc.sketch_mut(s.feature) {
                let out = s.handle(sf, &resp, &self.camera, rect, ui.ctx());
                self.dragging = out.dragging;
                s.draw(sf, &painter, &self.camera, rect);
            }
        } else {
            self.dragging = false;
        }
        // Over the sketch, so they show while it is edited too.
        self.draw_failed_points(&painter, rect);

        // Axis triad, drawn back to front so the axis nearest the viewer is on top.
        let o = rect.left_bottom() + egui::vec2(46.0, -46.0);
        painter.circle(o, 34.0, pal.float_fill.gamma_multiply(0.7), Stroke::new(1.0_f32, pal.border));
        let (r, g, b) = if pal.dark {
            (
                Color32::from_rgb(240, 100, 100),
                Color32::from_rgb(110, 200, 120),
                Color32::from_rgb(110, 150, 240),
            )
        } else {
            (Color32::from_rgb(200, 50, 50), Color32::from_rgb(40, 140, 60), Color32::from_rgb(50, 90, 210))
        };
        let mut axes = [(Vec3::X, r, "X"), (Vec3::Y, g, "Y"), (Vec3::Z, b, "Z")];
        axes.sort_by(|a, b| a.0.dot(self.camera.back).total_cmp(&b.0.dot(self.camera.back)));
        for (axis, color, name) in axes {
            let d = egui::vec2(axis.dot(self.camera.right) as f32, -axis.dot(self.camera.up) as f32) * 22.0;
            painter.line_segment([o, o + d], Stroke::new(2.2_f32, color));
            painter.circle_filled(o + d, 6.5, color);
            painter.text(
                o + d,
                egui::Align2::CENTER_CENTER,
                name,
                egui::FontId::proportional(9.5),
                Color32::WHITE,
            );
        }
        painter.circle_filled(o, 2.5, pal.text_weak);

        self.view_toolbar(ui, rect);
        if let Some(e) = &self.renderer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).error {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("OpenGL error: {e}"),
                egui::FontId::proportional(14.0),
                Color32::RED,
            );
        }
    }

    /// The floating view toolbar at the top of the viewport: standard views, zoom to fit and
    /// the edges toggle.
    fn view_toolbar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let pal = Palette::of(ui);
        let size = egui::vec2(6.0 * 30.0 + 9.0 + 16.0, 36.0);
        let bar =
            egui::Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 12.0 + size.y / 2.0), size);
        if !rect.contains_rect(bar) {
            return;
        }
        let painter = ui.painter_at(rect);
        painter.rect(
            bar.translate(egui::vec2(0.0, 2.0)),
            10.0,
            Color32::from_black_alpha(if pal.dark { 60 } else { 18 }),
            Stroke::NONE,
            egui::StrokeKind::Outside,
        );
        painter.rect(bar, 10.0, pal.float_fill, Stroke::new(1.0_f32, pal.border), egui::StrokeKind::Inside);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(egui::vec2(8.0, 4.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let ui = &mut child;
        ui.spacing_mut().item_spacing.x = 2.0;
        for (view, ic, key) in [
            (StdView::Front, Icon::ViewFront, 1),
            (StdView::Top, Icon::ViewTop, 5),
            (StdView::Right, Icon::ViewRight, 4),
            (StdView::Isometric, Icon::ViewIso, 7),
        ] {
            let label = format!("{} view", view.label());
            let tip = format!("{} (Ctrl+{key})", view.label());
            if theme::icon_button(ui, ic, &label, &tip, None).clicked() {
                self.camera.set_view(view);
                self.fit_pending = true;
            }
        }
        if theme::icon_button(ui, Icon::Fit, "Zoom to Fit", "Zoom to Fit (F)", None).clicked() {
            self.fit_pending = true;
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(7.0, 20.0), Sense::hover());
        ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0_f32, pal.border));
        if theme::icon_button(
            ui,
            Icon::Edges,
            "Shaded with edges",
            "Shaded with edges",
            Some(self.show_edges),
        )
        .clicked()
        {
            self.show_edges = !self.show_edges;
        }
    }

    /// The model edge nearest the cursor (within a few pixels) on the pick body.
    fn nearest_edge(&self, m: egui::Pos2, rect: egui::Rect) -> Option<EdgeRef> {
        let pb = self.pick_body.as_ref()?;
        let mut best: Option<(f32, EdgeRef)> = None;
        for e in &pb.edges {
            let (a, b) = (self.camera.project(e.seg[0], rect), self.camera.project(e.seg[1], rect));
            let ab = b - a;
            let t =
                if ab.length_sq() < 1e-6 { 0.0 } else { ((m - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) };
            let d = (a + ab * t - m).length();
            if d < 8.0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, e.faces));
            }
        }
        best.map(|b| b.1)
    }

    /// Adds or removes an edge or face from the fillet, chamfer or shell being edited.
    fn toggle_pick(&mut self, id: u32, edge: Option<EdgeRef>, face: Option<FaceId>) {
        let toggle = |list: &mut Vec<EdgeRef>, e: EdgeRef| match list.iter().position(|x| *x == e) {
            Some(i) => {
                list.remove(i);
            }
            None => list.push(e),
        };
        if let Some(f) = self.doc.feature_mut(id) {
            match (&mut f.kind, edge, face) {
                (FeatureKind::Fillet(fl), Some(e), _) => toggle(&mut fl.edges, e),
                (FeatureKind::Chamfer(ch), Some(e), _) => toggle(&mut ch.edges, e),
                // A flange or hem goes on one edge: a click picks it, or clears it again.
                (FeatureKind::Flange(fl), Some(e), _) => fl.edge = (fl.edge != Some(e)).then_some(e),
                (FeatureKind::Hem(h), Some(e), _) => h.edge = (h.edge != Some(e)).then_some(e),
                (FeatureKind::Shell(sh), _, Some(face)) => toggle_face(&mut sh.remove, face),
                (FeatureKind::Draft(d), _, Some(face)) => toggle_face(&mut d.faces, face),
                (FeatureKind::Dome(d), _, Some(face)) => toggle_face(&mut d.faces, face),
                (FeatureKind::LipGroove(l), _, Some(face)) => toggle_face(&mut l.faces, face),
                _ => {}
            }
        }
        self.rebuild();
    }

    /// Why the feature being edited failed, when it did. The geometry it names is on the
    /// part before the feature, which is what the editor shows.
    fn editing_failure(&self) -> Option<&anvil_model::FeatureError> {
        let (id, _) = self.pick_target()?;
        self.pick_body.as_ref()?;
        self.state.errors.get(&id)
    }

    fn draw_picked_edges(&self, painter: &egui::Painter, rect: egui::Rect) {
        let (Some((id, PickKind::Edges)), Some(pb)) = (self.pick_target(), &self.pick_body) else { return };
        // Edges the feature failed on, drawn over the picked ones in the error colour.
        let failed: &[EdgeRef] = self.editing_failure().map_or(&[], |e| &e.edges);
        let ctx = painter.ctx();
        let error = Palette::for_ctx(ctx, ctx.style().visuals.dark_mode).error;
        let chosen: &[EdgeRef] = match self.doc.feature(id).map(|f| &f.kind) {
            Some(FeatureKind::Fillet(f)) => &f.edges,
            Some(FeatureKind::Chamfer(c)) => &c.edges,
            Some(FeatureKind::Flange(f)) => f.edge.as_slice(),
            Some(FeatureKind::Hem(h)) => h.edge.as_slice(),
            _ => &[],
        };
        for e in &pb.edges {
            let color = if failed.contains(&e.faces) {
                error
            } else if chosen.contains(&e.faces) {
                Color32::from_rgb(255, 120, 0)
            } else if self.hover_edge == Some(e.faces) {
                Color32::from_rgb(255, 200, 40)
            } else {
                continue;
            };
            let (a, b) = (self.camera.project(e.seg[0], rect), self.camera.project(e.seg[1], rect));
            painter.line_segment([a, b], Stroke::new(3.0_f32, color));
        }
        let variable = match self.doc.feature(id).map(|f| &f.kind) {
            Some(FeatureKind::Fillet(f)) => f.variable.as_ref(),
            Some(FeatureKind::Chamfer(c)) => c.variable.as_ref(),
            _ => None,
        };
        if let Some(v) = variable {
            let project = |p: Vec3| self.camera.project(p, rect);
            variable_size::draw(painter, project, v, &pb.edges, self.variable_ui.hovered);
        }
    }

    fn draw_planes(&self, painter: &egui::Painter, rect: egui::Rect) {
        let sel_frame = match self.selection {
            Selection::Plane(p) => p.standard_frame(),
            Selection::Feature(id) => match self.doc.feature(id).map(|f| &f.kind) {
                Some(FeatureKind::Plane(_)) => self.state.frames.get(&id).copied(),
                _ => None,
            },
            _ => None,
        };
        let Some(f) = sel_frame else { return };
        let b = self.state.body.bounds();
        let s = if b.is_empty() { 50.0 } else { (b.diagonal() * 0.6).max(20.0) };
        let corners = [(-s, -s), (s, -s), (s, s), (-s, s)];
        let pts: Vec<egui::Pos2> =
            corners.iter().map(|&(x, y)| self.camera.project(f.to_world(Vec2 { x, y }), rect)).collect();
        painter.add(egui::Shape::convex_polygon(
            pts.clone(),
            Color32::from_rgba_unmultiplied(80, 140, 255, 40),
            Stroke::new(1.5_f32, Color32::from_rgb(60, 110, 230)),
        ));
    }

    /// The loose sketch ends a failed feature names, to mark in red: while a sketch is
    /// open, those in it that any feature failed on; otherwise those of the feature being
    /// edited, or selected in the tree.
    fn failed_points(&self) -> Vec<anvil_model::failure::SketchPoint> {
        if let Some(s) = &self.sketch {
            let mut all: Vec<_> = self
                .state
                .errors
                .values()
                .flat_map(|e| &e.points)
                .filter(|p| p.sketch == s.feature)
                .copied()
                .collect();
            all.sort_by_key(|p| p.point);
            all.dedup();
            return all;
        }
        let id = match (&self.editor, self.selection) {
            (Some(Editor::Feature { id, .. }), _) => *id,
            (None, Selection::Feature(id)) => id,
            _ => return Vec::new(),
        };
        self.state.errors.get(&id).map_or_else(Vec::new, |e| e.points.clone())
    }

    /// Rings round the loose sketch ends of [`Self::failed_points`], in the error colour.
    fn draw_failed_points(&self, painter: &egui::Painter, rect: egui::Rect) {
        let points = self.failed_points();
        if points.is_empty() {
            return;
        }
        let ctx = painter.ctx();
        let error = Palette::for_ctx(ctx, ctx.style().visuals.dark_mode).error;
        for p in points {
            let frame = match &self.sketch {
                Some(s) if s.feature == p.sketch => Some(s.frame),
                _ => self.state.frames.get(&p.sketch).copied(),
            };
            let at = self.doc.sketch(p.sketch).and_then(|sf| sf.sketch.points.get(p.point)).map(|q| q.pos());
            let (Some(frame), Some(at)) = (frame, at) else { continue };
            let c = self.camera.project(frame.to_world(at), rect);
            painter.circle_filled(c, 3.0, error);
            painter.circle_stroke(c, 7.0, Stroke::new(2.0_f32, error));
        }
    }

    fn draw_model_sketches(&self, painter: &egui::Painter, rect: egui::Rect) {
        let consumed: Vec<u32> = self
            .doc
            .features
            .iter()
            .filter(|f| !f.suppressed)
            .flat_map(|f| match &f.kind {
                FeatureKind::Extrude(e) => vec![e.sketch],
                FeatureKind::Revolve(r) => vec![r.sketch],
                _ => vec![],
            })
            .collect();
        // A sketch whose loose ends are marked is shown, so the marks sit on its curves.
        let marked: Vec<u32> = self.failed_points().iter().map(|p| p.sketch).collect();
        for f in &self.doc.features {
            let FeatureKind::Sketch(sf) = &f.kind else { continue };
            if self.sketch.as_ref().is_some_and(|s| s.feature == f.id) || f.suppressed {
                continue;
            }
            let selected = self.selection == Selection::Feature(f.id);
            if consumed.contains(&f.id) && !selected && !marked.contains(&f.id) {
                continue;
            }
            let Some(frame) = self.state.frames.get(&f.id) else { continue };
            let color =
                if selected { Color32::from_rgb(40, 110, 240) } else { Color32::from_rgb(90, 90, 100) };
            sketcher::draw_sketch_geometry(&sf.sketch, frame, painter, &self.camera, rect, &|_| color, 1.4);
        }
    }

    // ----- UI: windows -------------------------------------------------------------------

    fn file_props_window(&mut self, ctx: &egui::Context) {
        use anvil_io::props::sidecar::Origin;
        let Some(w) = &mut self.file_props else { return };
        let name = w.sheet.target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut open = true;
        let mut discard = false;
        egui::Window::new(format!("File Properties - {name}"))
            .id(egui::Id::new("file_props"))
            .open(&mut open)
            .default_width(560.0)
            .show(ctx, |ui| {
                let warn = Color32::from_rgb(170, 90, 0);
                match (&w.sheet.file, &w.sheet.live_error) {
                    (Some((Origin::FileLive(src), _)), _) => {
                        ui.weak(format!(
                            "Read from the file through its {}. AnvilCAD never modifies it.",
                            src.label()
                        ));
                    }
                    (Some((origin, _)), Some(e)) => {
                        ui.weak(format!(
                            "{}. This computer cannot read the file itself: {e}",
                            origin.label()
                        ));
                        if w.sheet.stale {
                            ui.colored_label(
                                warn,
                                "The file has changed since its properties were converted. Convert it again \
                                 with anvil-props to refresh them.",
                            );
                        }
                    }
                    (_, Some(e)) => {
                        ui.colored_label(warn, e);
                    }
                    _ => {}
                }
                if let Some(e) = &w.sheet.sidecar_error {
                    ui.colored_label(warn, format!("AnvilCAD property file: {e}"));
                }

                let rows = w.sheet.rows();
                let file_rows: Vec<_> = rows.iter().filter(|r| r.origin.is_file()).collect();
                ui.add_space(4.0);
                ui.label(RichText::new("Properties in the file").strong());
                if file_rows.is_empty() {
                    ui.weak("None found.");
                } else {
                    egui::Grid::new("file_props_grid").striped(true).num_columns(3).show(ui, |ui| {
                        ui.strong("Property Name");
                        ui.strong("Value");
                        ui.strong("Applies to");
                        ui.end_row();
                        for r in &file_rows {
                            ui.label(&r.name);
                            let v = ui.label(&r.value);
                            if let Some(e) = &r.expression {
                                v.on_hover_text(format!("Text expression: {e}"));
                            }
                            ui.weak(
                                r.configuration
                                    .as_deref()
                                    .map(|c| format!("Configuration {c}"))
                                    .unwrap_or("File".into()),
                            );
                            ui.end_row();
                        }
                    });
                }

                ui.add_space(6.0);
                ui.label(RichText::new("AnvilCAD properties").strong());
                ui.weak(format!(
                    "Kept beside the file in {}, so the file stays untouched.",
                    w.sheet.sidecar_path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                ));
                let mut del = None;
                let names: Vec<String> = file_rows
                    .iter()
                    .filter(|r| r.configuration.is_none())
                    .map(|r| r.name.to_lowercase())
                    .collect();
                egui::Grid::new("anvil_props_grid").striped(true).num_columns(4).show(ui, |ui| {
                    for (i, p) in w.sheet.sidecar.properties.iter_mut().enumerate() {
                        w.unsaved |=
                            ui.add_sized([130.0, 20.0], egui::TextEdit::singleline(&mut p.name)).changed();
                        egui::ComboBox::from_id_salt(("fptype", i))
                            .selected_text(p.kind.label())
                            .width(90.0)
                            .show_ui(ui, |ui| {
                                for k in PropertyKind::ALL {
                                    w.unsaved |= ui.selectable_value(&mut p.kind, k, k.label()).changed();
                                }
                            });
                        w.unsaved |=
                            ui.add_sized([220.0, 20.0], egui::TextEdit::singleline(&mut p.value)).changed();
                        ui.horizontal(|ui| {
                            if ui.small_button("x").clicked() {
                                del = Some(i);
                            }
                            if names.contains(&p.name.to_lowercase()) {
                                ui.colored_label(warn, "(!)").on_hover_text(
                                    "The file has a property with this name too. Both are kept; the file's \
                                     own value is what other programs show.",
                                );
                            }
                        });
                        ui.end_row();
                    }
                });
                if let Some(i) = del {
                    w.sheet.sidecar.properties.remove(i);
                    w.unsaved = true;
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut w.new_name)
                            .hint_text("new property name")
                            .desired_width(160.0),
                    );
                    if ui.button("Add").clicked() && !w.new_name.trim().is_empty() {
                        w.sheet.sidecar.properties.push(CustomProperty {
                            name: w.new_name.trim().into(),
                            kind: PropertyKind::Text,
                            value: String::new(),
                        });
                        w.new_name.clear();
                        w.unsaved = true;
                    }
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(w.unsaved, egui::Button::new("Save AnvilCAD properties")).clicked() {
                        match w.sheet.save() {
                            Ok(()) => {
                                w.unsaved = false;
                                w.status = Some(format!("Saved to {}", w.sheet.sidecar_path.display()));
                            }
                            Err(e) => w.status = Some(format!("Save failed: {e}")),
                        }
                    }
                    if w.unsaved {
                        ui.colored_label(warn, "Unsaved changes");
                        if w.status.as_deref() == Some(CLOSE_UNSAVED) && ui.button("Discard").clicked() {
                            discard = true;
                        }
                    }
                });
                if let Some(s) = &w.status {
                    ui.weak(s);
                }

                if let Some((_, fp)) = &w.sheet.file {
                    if !fp.summary.is_empty() {
                        ui.collapsing("Summary", |ui| {
                            egui::Grid::new("file_summary").num_columns(2).show(ui, |ui| {
                                for s in &fp.summary {
                                    ui.label(&s.name);
                                    ui.label(&s.value);
                                    ui.end_row();
                                }
                            });
                        });
                    }
                    if !fp.notes.is_empty() {
                        ui.collapsing(format!("Notes ({})", fp.notes.len()), |ui| {
                            for n in &fp.notes {
                                ui.label(n);
                            }
                        });
                    }
                }
                ui.separator();
                ui.weak(&w.about);
            });
        if discard {
            self.file_props = None;
        } else if !open {
            if w.unsaved {
                w.status = Some(CLOSE_UNSAVED.into());
            } else {
                self.file_props = None;
            }
        }
    }

    /// Turns the section view on (with one plane, the Front plane, the first time) or off.
    fn toggle_section(&mut self) {
        let v = self.doc.section.get_or_insert_with(|| SectionView {
            planes: vec![SectionPlane {
                plane: PlaneRef::Front,
                offset: 0.0,
                rotate_x: 0.0,
                rotate_y: 0.0,
                reverse: false,
            }],
            on: false,
        });
        v.on = !v.on;
        self.rebuild();
    }

    fn section_window(&mut self, ctx: &egui::Context) {
        let Some(v) = self.doc.section.as_mut().filter(|v| v.on) else { return };
        let mut changed = false;
        let mut open = true;
        egui::Window::new("Section View").open(&mut open).resizable(false).show(ctx, |ui| {
            let mut remove = None;
            for (i, sp) in v.planes.iter_mut().enumerate() {
                ui.label(format!("Section {}", i + 1));
                ui.horizontal(|ui| {
                    for p in [PlaneRef::Front, PlaneRef::Top, PlaneRef::Right] {
                        changed |= ui.selectable_value(&mut sp.plane, p, p.label()).changed();
                    }
                });
                for (label, val, speed) in [
                    ("Offset (mm)", &mut sp.offset, 0.5),
                    ("X rotation (deg)", &mut sp.rotate_x, 1.0),
                    ("Y rotation (deg)", &mut sp.rotate_y, 1.0),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        changed |= ui.add(egui::DragValue::new(val).speed(speed)).changed();
                    });
                }
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut sp.reverse, "Reverse").changed();
                    if i > 0 && ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
                ui.separator();
            }
            if let Some(i) = remove {
                v.planes.remove(i);
                changed = true;
            }
            if v.planes.len() < 3 && ui.button("Add a section plane").clicked() {
                v.planes.push(SectionPlane {
                    plane: PlaneRef::Right,
                    offset: 0.0,
                    rotate_x: 0.0,
                    rotate_y: 0.0,
                    reverse: false,
                });
                changed = true;
            }
            ui.weak("The section changes only the view, never the part.");
        });
        if !open {
            v.on = false;
            changed = true;
        }
        if changed {
            self.rebuild();
        }
    }

    fn measure_window(&mut self, ctx: &egui::Context) {
        let Some(picks) = self.measure.clone() else { return };
        let mut open = true;
        egui::Window::new("Measure").open(&mut open).resizable(false).show(ctx, |ui| {
            if picks.is_empty() {
                ui.label("Click faces or edges to measure them. Click a pick again to drop it, or empty space to start over.");
                return;
            }
            match measure::measure(&self.state, &picks, &measure::MeasureOptions::default()) {
                Ok(m) => {
                    egui::Grid::new("measure").num_columns(2).show(ui, |ui| {
                        for (k, v) in measure::summary_lines(&m) {
                            ui.label(k);
                            ui.monospace(v);
                            ui.end_row();
                        }
                    });
                    if !m.exact {
                        ui.weak("Measured on the faceted body.");
                    }
                }
                Err(e) => {
                    ui.colored_label(Palette::of(ui).error, e);
                }
            }
            if ui.button("Clear").clicked() {
                self.measure = Some(Vec::new());
            }
        });
        if !open {
            self.measure = None;
        }
    }

    fn windows(&mut self, ctx: &egui::Context) {
        self.measure_window(ctx);
        self.section_window(ctx);
        let mut open = self.windows.properties;
        egui::Window::new("Properties").open(&mut open).default_width(460.0).show(ctx, |ui| {
            ui.label(RichText::new("Material").strong());
            let current = self
                .doc
                .material
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "<not specified>".into());
            egui::ComboBox::from_id_salt("material").selected_text(current).show_ui(ui, |ui| {
                if ui.selectable_label(self.doc.material.is_none(), "<not specified>").clicked() {
                    self.doc.material = None;
                }
                for class in [MaterialClass::Metal, MaterialClass::Plastic] {
                    ui.separator();
                    ui.weak(class.label());
                    for m in Material::library().into_iter().filter(|m| m.class == class) {
                        let sel = self.doc.material.as_ref().is_some_and(|c| c.name == m.name);
                        if ui.selectable_label(sel, format!("{}  ({} g/cm³)", m.name, m.density)).clicked() {
                            self.doc.material = Some(m);
                        }
                    }
                }
            });
            if let Some(m) = &mut self.doc.material {
                if m.min_wall == 0.0 {
                    *m = m.resolved();
                }
                egui::Grid::new("material").num_columns(2).striped(true).show(ui, |ui| {
                    ui.label("Density (g/cm³)");
                    ui.add(egui::DragValue::new(&mut m.density).speed(0.01).range(0.0..=100.0));
                    ui.end_row();
                    let known = |v: f64, unit: &str| if v > 0.0 { format!("{v} {unit}") } else { "-".into() };
                    for (label, value) in [
                        ("Class", m.class.label().to_string()),
                        ("Yield strength", known(m.yield_strength, "MPa")),
                        ("Tensile strength", known(m.tensile_strength, "MPa")),
                        ("Elastic modulus", known(m.elastic_modulus, "GPa")),
                        ("Thermal conductivity", known(m.thermal_conductivity, "W/(m·K)")),
                        ("Thinnest machined wall", known(m.min_wall, "mm")),
                        (
                            "Smallest bend radius",
                            m.min_bend_ratio
                                .map(|r| format!("{r} x thickness"))
                                .unwrap_or_else(|| "not bent as sheet".into()),
                        ),
                    ] {
                        ui.label(label);
                        ui.label(value);
                        ui.end_row();
                    }
                });
                ui.weak("Nominal datasheet values; a supplier's certificate governs a real part.");
            }
            ui.separator();
            ui.label(RichText::new("Custom Properties").strong());
            let mut del = None;
            egui::Grid::new("props").striped(true).num_columns(4).show(ui, |ui| {
                ui.strong("Property Name");
                ui.strong("Type");
                ui.strong("Value / Text Expression");
                ui.end_row();
                for (i, p) in self.doc.custom_properties.iter_mut().enumerate() {
                    ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(120.0));
                    egui::ComboBox::from_id_salt(("ptype", i))
                        .selected_text(p.kind.label())
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            for k in PropertyKind::ALL {
                                ui.selectable_value(&mut p.kind, k, k.label());
                            }
                        });
                    match p.kind {
                        PropertyKind::YesNo => {
                            let mut b = p.value.eq_ignore_ascii_case("yes");
                            if ui.checkbox(&mut b, "").changed() {
                                p.value = if b { "Yes".into() } else { "No".into() };
                            }
                        }
                        _ => {
                            ui.add(egui::TextEdit::singleline(&mut p.value).desired_width(180.0));
                        }
                    }
                    if ui.small_button("x").clicked() {
                        del = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = del {
                self.doc.custom_properties.remove(i);
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_prop)
                        .hint_text("new property name")
                        .desired_width(160.0),
                );
                if ui.button("Add").clicked() && !self.new_prop.trim().is_empty() {
                    self.doc.custom_properties.push(CustomProperty {
                        name: self.new_prop.trim().into(),
                        kind: PropertyKind::Text,
                        value: String::new(),
                    });
                    self.new_prop.clear();
                }
            });
            ui.separator();
            let m = self.state.mass_report(&self.doc);
            ui.weak(format!(
                "Evaluated: Volume = {:.2} mm³{}",
                m.props.volume,
                m.mass.map(|g| format!(", Mass = {g:.2} g")).unwrap_or_default()
            ));
        });
        self.windows.properties = open;

        let mut open = self.windows.equations;
        let mut changed = false;
        egui::Window::new("Equations - Global Variables").open(&mut open).default_width(420.0).show(
            ctx,
            |ui| {
                let mut del = None;
                let mut renamed = Vec::new();
                egui::Grid::new("vars").striped(true).num_columns(4).show(ui, |ui| {
                    ui.strong("Name");
                    ui.strong("Value / Equation");
                    ui.strong("Evaluates to");
                    ui.end_row();
                    for (i, v) in self.doc.variables.iter_mut().enumerate() {
                        let old = v.name.clone();
                        if ui.add(egui::TextEdit::singleline(&mut v.name).desired_width(100.0)).changed() {
                            renamed.push((old, v.name.clone()));
                            changed = true;
                        }
                        changed |=
                            ui.add(egui::TextEdit::singleline(&mut v.expr).desired_width(140.0)).changed();
                        match (self.state.variables.get(&v.name), self.state.variable_errors.get(&v.name)) {
                            (Some(x), _) => {
                                ui.label(sketcher::format_num(*x));
                            }
                            (_, Some(e)) => {
                                ui.colored_label(Color32::from_rgb(200, 30, 30), "error").on_hover_text(e);
                            }
                            _ => {
                                ui.label("");
                            }
                        }
                        if ui.small_button("x").clicked() {
                            del = Some(i);
                        }
                        ui.end_row();
                    }
                });
                for (old, new) in renamed {
                    self.doc.rename_configured_variable(&old, &new);
                }
                if let Some(i) = del {
                    self.doc.variables.remove(i);
                    changed = true;
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_var)
                            .hint_text("new variable")
                            .desired_width(120.0),
                    );
                    if ui.button("Add").clicked() && !self.new_var.trim().is_empty() {
                        self.doc.variables.push(GlobalVariable {
                            name: self.new_var.trim().into(),
                            expr: "0".into(),
                            comment: String::new(),
                        });
                        self.new_var.clear();
                        changed = true;
                    }
                });
                ui.weak("Link a dimension to a variable by typing =name in its value box.");
            },
        );
        self.windows.equations = open;
        if changed {
            self.rebuild();
        }

        let mut open = self.windows.mass;
        egui::Window::new("Mass Properties").open(&mut open).show(ctx, |ui| {
            let m = self.state.mass_report(&self.doc);
            let b = self.state.body.bounds();
            egui::Grid::new("mass").num_columns(2).show(ui, |ui| {
                ui.label("Material");
                ui.label(
                    self.doc
                        .material
                        .as_ref()
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| "<not specified>".into()),
                );
                ui.end_row();
                ui.label("Mass");
                ui.label(
                    m.mass
                        .map(|g| format!("{g:.3} g  ({:.4} kg, {:.4} lb)", g / 1000.0, g / 453.592_37))
                        .unwrap_or_else(|| "assign a material".into()),
                );
                ui.end_row();
                ui.label("Volume");
                ui.label(format!("{:.3} mm³", m.props.volume));
                ui.end_row();
                ui.label("Surface area");
                ui.label(format!("{:.3} mm²", m.props.surface_area));
                ui.end_row();
                let c = m.props.centroid;
                ui.label("Center of mass");
                ui.label(format!("X = {:.3}  Y = {:.3}  Z = {:.3} mm", c.x, c.y, c.z));
                ui.end_row();
                if let Some(p) = m.principal {
                    ui.label("Principal moments");
                    ui.label(format!(
                        "{:.4e}  {:.4e}  {:.4e} g·mm² (about the center of mass)",
                        p[0], p[1], p[2]
                    ));
                    ui.end_row();
                }
                if let Some(t) = m.inertia {
                    ui.label("Inertia tensor");
                    ui.label(format!(
                        "Ixx {:.4e}  Iyy {:.4e}  Izz {:.4e}\nIxy {:.4e}  Iyz {:.4e}  Izx {:.4e} g·mm²",
                        t[0][0], t[1][1], t[2][2], t[0][1], t[1][2], t[2][0]
                    ));
                    ui.end_row();
                }
                if !b.is_empty() {
                    let s = b.max - b.min;
                    ui.label("Bounding box");
                    ui.label(format!("{:.3} x {:.3} x {:.3} mm", s.x, s.y, s.z));
                    ui.end_row();
                }
            });
            ui.weak("Curved faces are faceted to 0.01 mm chord tolerance.");
        });
        self.windows.mass = open;

        let mut open = self.windows.dfm;
        let mut rerun = false;
        let mut focus = self.dfm.focus;
        egui::Window::new("Check Design").open(&mut open).default_width(520.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Process");
                for p in dfm::Process::ALL {
                    if p == dfm::Process::Fdm {
                        ui.separator();
                        ui.label("3D print");
                    }
                    if ui
                        .selectable_label(self.dfm.process == p, p.short_label())
                        .on_hover_text(p.label())
                        .clicked()
                        && self.dfm.process != p
                    {
                        self.dfm.process = p;
                        // Each kind of printer has its own limits; keep the build direction.
                        let up = self.dfm.print.up;
                        self.dfm.print = dfm::PrintSettings { up, ..dfm::PrintSettings::defaults(p) };
                        rerun = true;
                    }
                }
                if ui.button("Run").clicked() {
                    rerun = true;
                }
            });
            let material = self.doc.material.as_ref().map(|m| m.name.clone());
            if self.dfm.process.is_printing() {
                rerun |= print_settings_ui(ui, self.dfm.process, &mut self.dfm.print);
            } else {
                ui.label(match &material {
                    Some(name) => format!("Material: {name}"),
                    None => "No material assigned: general limits are used.".into(),
                });
            }
            if self.dfm.stale || (self.dfm.report.is_some() && material != self.dfm.material) {
                ui.colored_label(
                    Color32::from_rgb(200, 120, 0),
                    "The part changed since this check; run it again.",
                );
            }
            let Some(report) = &self.dfm.report else { return };
            ui.separator();
            let (e, w, n) = (
                report.count(dfm::Severity::Error),
                report.count(dfm::Severity::Warning),
                report.count(dfm::Severity::Note),
            );
            let plural =
                |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
            let mut summary =
                format!("{}, {}, {}", plural(e, "error"), plural(w, "warning"), plural(n, "note"));
            if let Some(t) = report.thickness {
                summary += &format!(" · sheet {t:.2} mm thick, {} bends", report.bends);
            }
            if let Some(h) = report.height.filter(|_| self.dfm.process.is_printing()) {
                let layers = (h / self.dfm.print.layer).ceil();
                summary += &format!(" · {h:.1} mm tall, {layers:.0} layers");
            }
            ui.strong(summary);
            if report.findings.is_empty() {
                ui.label("Nothing to flag for this process.");
            }
            egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                for (i, f) in report.findings.iter().enumerate() {
                    let color = match f.severity {
                        dfm::Severity::Error => Color32::from_rgb(200, 40, 40),
                        dfm::Severity::Warning => Color32::from_rgb(200, 120, 0),
                        dfm::Severity::Note => Color32::from_rgb(90, 90, 100),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(color, f.severity.label());
                        let text = RichText::new(f.rule).strong();
                        if ui
                            .selectable_label(focus == Some(i), text)
                            .on_hover_text("Show its faces")
                            .clicked()
                        {
                            focus = if focus == Some(i) { None } else { Some(i) };
                        }
                        if f.count > 1 {
                            ui.strong(format!("x{}", f.count));
                        }
                        ui.label(&f.message);
                    });
                }
            });
            ui.weak(if self.dfm.process.is_printing() {
                "Limits are rules of thumb for a common printer; set them for yours and its material."
            } else {
                "Limits are common shop rules of thumb; check them with your supplier."
            });
        });
        if open && rerun {
            self.run_dfm();
        } else if focus != self.dfm.focus {
            self.dfm.focus = focus;
            self.scene_dirty = true;
        }
        if open != self.windows.dfm {
            self.scene_dirty = true;
        }
        self.windows.dfm = open;

        let mut open = self.windows.about;
        egui::Window::new("About AnvilCAD").open(&mut open).show(ctx, |ui| {
            ui.heading(format!("AnvilCAD {}", env!("CARGO_PKG_VERSION")));
            ui.label("Free and open source parametric 3D CAD, written in Rust.");
            ui.label("Licensed under MIT OR Apache-2.0.");
        });
        self.windows.about = open;

        self.file_props_window(ctx);
        self.recovery_window(ctx);

        if let Some((title, body)) = self.message.clone() {
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(body);
                    if ui.button("OK").clicked() {
                        self.message = None;
                    }
                });
        }
        if let Some(f) = self.file_failure.clone() {
            egui::Window::new(f.title())
                .id(egui::Id::new("file_failure"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    file_failure(ui, &f);
                    ui.add_space(4.0);
                    if ui.button("OK").clicked() {
                        self.file_failure = None;
                    }
                });
        }

        if let Some(action) = self.confirm {
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Save changes to {}?", self.part_name()));
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            self.confirm = None;
                            self.save(false);
                            if !self.is_dirty() {
                                self.perform(action);
                            }
                        }
                        if ui.button("Don't Save").clicked() {
                            self.confirm = None;
                            self.perform(action);
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm = None;
                        }
                    });
                });
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::P)) {
            self.scripting.palette = Some(Default::default());
            let _ = self.run_builtin(ctx, "Command Palette");
        }
        let ctrl = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if ctrl(Key::Z) {
            self.undo();
        }
        if ctrl(Key::Y) {
            self.redo();
        }
        if ctrl(Key::S) {
            self.save(false);
        }
        if ctrl(Key::O) {
            self.request(PendingAction::Open);
        }
        if ctrl(Key::N) {
            self.request(PendingAction::New);
        }
        if ctrl(Key::B) {
            self.rebuild();
        }
        let tabs = [Tab::Features, Tab::Sketch, Tab::SheetMetal, Tab::Evaluate];
        let at = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        if ctrl(Key::PageDown) {
            self.tab = tabs[(at + 1) % tabs.len()];
        }
        if ctrl(Key::PageUp) {
            self.tab = tabs[(at + tabs.len() - 1) % tabs.len()];
        }
        let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7];
        for (k, v) in keys.iter().zip(StdView::ALL) {
            if ctrl(*k) {
                self.camera.set_view(v);
                self.fit_pending = true;
            }
        }
        if ctrl(Key::Num8) {
            if let Some(s) = &self.sketch {
                let f = s.frame;
                self.camera.normal_to(&f);
            }
        }
        let (f, del, esc, arrows) = ctx.input(|i| {
            (
                i.key_pressed(Key::F),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::Escape),
                (
                    i.key_pressed(Key::ArrowLeft) as i32 - i.key_pressed(Key::ArrowRight) as i32,
                    i.key_pressed(Key::ArrowUp) as i32 - i.key_pressed(Key::ArrowDown) as i32,
                ),
            )
        });
        if f {
            self.fit_pending = true;
        }
        if arrows != (0, 0) {
            self.camera.orbit(arrows.0 as f64 * -20.0, arrows.1 as f64 * -20.0);
        }
        if self.dragging_component() {
            if esc {
                self.cancel_component_drag();
            }
        } else if self.in_assembly() {
            if del {
                self.delete_assembly_selection();
            }
            if esc {
                if let Some(s) = &mut self.asm {
                    s.mate = None;
                    s.selection = assembly::AsmSelection::None;
                }
                self.scene_dirty = true;
            }
        } else if self.sketch.is_none() {
            if del && matches!(self.selection, Selection::Feature(_)) && self.editor.is_none() {
                self.delete_selected_feature();
            }
            if esc {
                if matches!(self.editor, Some(Editor::PickPlane(_))) {
                    self.editor = None;
                } else if self.editor.is_none() {
                    self.selection = Selection::None;
                    self.scene_dirty = true;
                }
            }
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = &mut self.screenshot else { return };
        *frames += 1;
        if *frames == 8 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        let path = path.clone();
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            if let Err(e) = write_png(&path, &img) {
                eprintln!("anvilcad: could not write screenshot {}: {e}", path.display());
            }
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

/// Writes an egui screenshot as an RGBA PNG.
fn write_png(path: &std::path::Path, img: &egui::ColorImage) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.size[0] as u32, img.size[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    w.write_image_data(img.as_raw())?;
    w.finish()?;
    Ok(())
}

// ----- headless harness API --------------------------------------------------------------

impl AnvilApp {
    /// Answers file dialogs from [`AnvilApp::queue_file_dialog`] instead of opening native
    /// dialogs. Used by the headless harness so a run never opens a window.
    pub fn script_file_dialogs(&mut self) {
        self.scripted_dialogs.get_or_insert_with(VecDeque::new);
    }

    /// Queues the answer to the next file dialog: a path, or `None` to cancel it.
    pub fn queue_file_dialog(&mut self, answer: Option<PathBuf>) {
        self.scripted_dialogs.get_or_insert_with(VecDeque::new).push_back(answer);
    }

    /// The file dialogs asked for since the last call.
    pub fn take_dialog_requests(&mut self) -> Vec<DialogRequest> {
        std::mem::take(&mut self.dialog_log)
    }

    /// Opens a part, template or STEP file, as File > Open would (asking nothing).
    pub fn open_file(&mut self, p: &Path) {
        self.open_path(p);
    }

    /// Replaces the document with the sample part.
    pub fn open_sample(&mut self) {
        self.load_document(crate::sample::sample_part(), None);
    }

    /// Replaces the document with an empty part.
    pub fn new_document(&mut self) {
        self.start_new_part();
    }

    /// The part being edited.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The viewport's rectangle in points, once a frame has been drawn.
    pub fn viewport_rect(&self) -> egui::Rect {
        self.view_rect
    }

    /// Screen position (in points) of a model point.
    pub fn project(&self, p: Vec3) -> egui::Pos2 {
        self.camera.project(p, self.view_rect)
    }

    /// Screen position (in points) of a point in the sketch being edited.
    pub fn project_sketch(&self, x: f64, y: f64) -> Option<egui::Pos2> {
        let s = self.sketch.as_ref()?;
        Some(self.camera.project(s.frame.to_world(Vec2 { x, y }), self.view_rect))
    }

    /// A summary of what the user would see, as JSON: the feature tree, rebuild errors,
    /// the body's mass properties, the open sketch, editor, windows and dialogs.
    /// The part's bodies by name, as scripts refer to them: the feature that last changed
    /// each, with `[n]` when that feature left several (its place among them, from 1).
    pub fn body_names(&self) -> Vec<String> {
        let names = &self.state.body_names;
        // In tree order, then by number, however the kernel happens to hold them.
        let mut sorted = names.clone();
        sorted.sort_by_key(|b| (self.doc.index_of(b.feature).unwrap_or(usize::MAX), b.index));
        sorted
            .iter()
            .map(|b| {
                let name = self
                    .doc
                    .feature(b.feature)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| b.feature.to_string());
                if names.iter().filter(|o| o.feature == b.feature).count() > 1 {
                    format!("{name}[{}]", b.index)
                } else {
                    name
                }
            })
            .collect()
    }

    pub fn snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let features: Vec<_> = self
            .doc
            .features
            .iter()
            .enumerate()
            .map(|(i, f)| {
                json!({
                    "id": f.id,
                    "name": f.name,
                    "kind": kind_name(&f.kind),
                    "suppressed": f.suppressed,
                    "rolled_back": self.doc.rollback.is_some_and(|r| i >= r),
                    "error": self.state.errors.get(&f.id).map(|e| e.message()),
                    "error_info": self.state.errors.get(&f.id),
                    "sketch_status": self.state.sketch_status.get(&f.id).map(|s| s.status_text()),
                })
            })
            .collect();
        let body = &self.state.body;
        let body = if body.is_empty() {
            json!({ "empty": true })
        } else {
            let m = body.mass_properties();
            let b = body.bounds();
            json!({
                "empty": false,
                "volume": m.volume,
                "surface_area": m.surface_area,
                "centroid": [m.centroid.x, m.centroid.y, m.centroid.z],
                "bounds": { "min": [b.min.x, b.min.y, b.min.z], "max": [b.max.x, b.max.y, b.max.z] },
                "open_edges": body.open_edges(),
                "exact": self.state.exact.is_some(),
                "triangles": self.mesh.indices.len(),
            })
        };
        let sketch = self.sketch.as_ref().map(|s| {
            let sk = self.doc.sketch(s.feature).map(|f| &f.sketch);
            json!({
                "feature": s.feature,
                "tool": s.tool.label(),
                "status": s.status.status_text(),
                "dof": s.status.dof,
                "points": sk.map(|k| k.points.len()),
                "entities": sk.map(|k| k.entities.len()),
                "constraints": sk.map(|k| k.constraints.len()),
                "selected": s.selection.len(),
                "editing_dimension": s.dim_edit.as_ref().map(|(i, text)| json!({ "constraint": i, "text": text })),
                "dimension_picks": s.picks.len(),
                "over_defining_dimension": s.over_define,
                "reference_dimensions": sk.map(|k| k.annotations.iter().filter(|a| a.reference).count()),
            })
        });
        let editor = match &self.editor {
            None => serde_json::Value::Null,
            Some(Editor::PickPlane(p)) => json!({ "picking_plane_for": format!("{p:?}") }),
            Some(Editor::Feature { id, is_new, .. }) => json!({
                "feature": id,
                "kind": self.doc.feature(*id).map(|f| kind_name(&f.kind)),
                "new": is_new,
            }),
        };
        let configurations: Vec<_> = self
            .doc
            .configuration_tree()
            .into_iter()
            .filter_map(|(id, _)| self.doc.configuration(id))
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "active": c.id == self.doc.active_configuration,
                    "parent": c.parent.and_then(|p| self.doc.configuration(p)).map(|p| p.name.clone()),
                    "description": c.description,
                    "suppress_new_features": c.suppress_new_features,
                })
            })
            .collect();
        let configured: Vec<_> = self
            .doc
            .configured
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let values: serde_json::Map<String, serde_json::Value> = self
                    .doc
                    .configurations
                    .iter()
                    .map(|c| (c.name.clone(), json!(self.doc.resolved_value(i, c.id).map(|v| v.text()))))
                    .collect();
                json!({ "parameter": self.doc.param_label(&p.param), "values": values })
            })
            .collect();
        let w = &self.windows;
        let r = self.view_rect;
        json!({
            "title": self.title(),
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "dirty": self.is_dirty(),
            "status": self.status,
            "tab": format!("{:?}", self.tab),
            "selection": format!("{:?}", self.selection),
            "features": features,
            "errors": self.state.errors.len(),
            "body": body,
            "bodies": self.body_names(),
            "material": self.doc.material.as_ref().map(|m| m.name.clone()),
            "variables": self.state.variables,
            "manager": format!("{:?}", self.cfg.manager),
            "configurations": configurations,
            "active_configuration": self.doc.active_configuration_name(),
            "configured": configured,
            "sketch": sketch,
            "editor": editor,
            "windows": {
                "properties": w.properties, "equations": w.equations, "mass": w.mass,
                "dfm": w.dfm, "about": w.about,
                "configuration_table": self.cfg.table,
                "configuration_properties": self.cfg.props.is_some(),
            },
            "message": self.message.as_ref().map(|(t, m)| json!({ "title": t, "text": m })),
            "file_error": self.file_failure.as_ref().map(|f| json!({
                "title": f.title(),
                "cause": f.cause,
                "suggestion": f.suggestion,
                "details": f.details,
            })),
            "confirm": self.confirm.map(|a| format!("{a:?}")),
            "undo": self.undo.len(),
            "redo": self.redo.len(),
            "viewport": [r.min.x, r.min.y, r.max.x, r.max.y],
            "assembly": self.assembly_snapshot(),
        })
    }
}

fn kind_name(k: &FeatureKind) -> &'static str {
    match k {
        FeatureKind::Sketch(_) => "Sketch",
        FeatureKind::Extrude(e) if e.op == BodyOp::Cut => "ExtrudedCut",
        FeatureKind::Extrude(_) => "Extrude",
        FeatureKind::Revolve(r) if r.op == BodyOp::Cut => "RevolvedCut",
        FeatureKind::Revolve(_) => "Revolve",
        FeatureKind::Plane(_) => "Plane",
        FeatureKind::LinearPattern(_) => "LinearPattern",
        FeatureKind::CircularPattern(_) => "CircularPattern",
        FeatureKind::ImportedBody(_) => "ImportedBody",
        FeatureKind::Fillet(_) => "Fillet",
        FeatureKind::Chamfer(_) => "Chamfer",
        FeatureKind::Shell(_) => "Shell",
        FeatureKind::Hole(_) => "Hole",
        FeatureKind::Mirror(_) => "Mirror",
        FeatureKind::SketchPattern(_) => "SketchPattern",
        FeatureKind::Axis(_) => "Axis",
        FeatureKind::Point(_) => "Point",
        FeatureKind::CoordSys(_) => "CoordinateSystem",
        FeatureKind::Sweep(_) => "Sweep",
        FeatureKind::Draft(_) => "Draft",
        FeatureKind::Dome(_) => "Dome",
        FeatureKind::Loft(_) => "Loft",
        FeatureKind::Combine(_) => "Combine",
        FeatureKind::Rib(_) => "Rib",
        FeatureKind::FastenerBoss(_) => "FastenerBoss",
        FeatureKind::SnapHook(_) => "SnapHook",
        FeatureKind::BaseFlange(_) => "BaseFlange",
        FeatureKind::Flange(_) => "Flange",
        FeatureKind::Hem(_) => "Hem",
        FeatureKind::LipGroove(_) => "LipGroove",
        FeatureKind::MoveCopy(_) => "MoveCopy",
        FeatureKind::DeleteBody(_) => "DeleteBody",
        FeatureKind::Split(_) => "Split",
        FeatureKind::Scale(_) => "Scale",
    }
}

fn icon(k: &FeatureKind) -> Icon {
    match k {
        FeatureKind::Sketch(_) => Icon::Sketch,
        FeatureKind::Extrude(e) if e.op == BodyOp::Cut => Icon::ExtrudeCut,
        FeatureKind::Extrude(_) => Icon::Extrude,
        FeatureKind::Revolve(r) if r.op == BodyOp::Cut => Icon::RevolveCut,
        FeatureKind::Revolve(_) => Icon::Revolve,
        FeatureKind::Plane(_) => Icon::Plane,
        FeatureKind::LinearPattern(_) => Icon::LinearPattern,
        FeatureKind::CircularPattern(_) => Icon::CircularPattern,
        FeatureKind::ImportedBody(_) => Icon::Imported,
        FeatureKind::Fillet(_) => Icon::Fillet,
        FeatureKind::Chamfer(_) => Icon::Chamfer,
        FeatureKind::Shell(_) => Icon::Shell,
        FeatureKind::Hole(_) => Icon::Hole,
        FeatureKind::Mirror(_) => Icon::MirrorFeature,
        FeatureKind::SketchPattern(_) => Icon::LinearPattern,
        FeatureKind::Axis(_) | FeatureKind::Point(_) | FeatureKind::CoordSys(_) => Icon::Plane,
        FeatureKind::Sweep(_) => Icon::Sweep,
        FeatureKind::Draft(_) => Icon::Draft,
        FeatureKind::Dome(_) => Icon::Dome,
        FeatureKind::Loft(_) => Icon::Loft,
        FeatureKind::Rib(_) => Icon::Rib,
        FeatureKind::FastenerBoss(_) => Icon::FastenerBoss,
        FeatureKind::SnapHook(_) => Icon::SnapHook,
        FeatureKind::BaseFlange(_) => Icon::BaseFlange,
        FeatureKind::Flange(_) => Icon::Flange,
        FeatureKind::Hem(_) => Icon::Hem,
        FeatureKind::LipGroove(_) => Icon::LipGroove,
        FeatureKind::Combine(_)
        | FeatureKind::MoveCopy(_)
        | FeatureKind::DeleteBody(_)
        | FeatureKind::Split(_)
        | FeatureKind::Scale(_) => Icon::Bodies,
    }
}

/// The lip and groove's property panel: lip or groove, which edge, the lip's size and the
/// clearances, with both halves' sizes worked out.
fn lip_groove_editor(
    ui: &mut egui::Ui,
    l: &mut LipGrooveFeature,
    bufs: &mut HashMap<&'static str, String>,
    vars: &std::collections::BTreeMap<String, f64>,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_label("Make").selected_text(l.kind.label()).show_ui(ui, |ui| {
        for k in LipOrGroove::ALL {
            changed |= ui.selectable_value(&mut l.kind, k, k.label()).changed();
        }
    });
    egui::ComboBox::from_label("Along").selected_text(l.edge.label()).show_ui(ui, |ui| {
        for e in RimEdge::ALL {
            changed |= ui.selectable_value(&mut l.edge, e, e.label()).changed();
        }
    });
    ui.add_space(4.0);
    theme::section_label(ui, "Lip");
    changed |= dim_edit(ui, "Width (mm)", &mut l.width, bufs, "width", vars);
    changed |= dim_edit(ui, "Height (mm)", &mut l.height, bufs, "height", vars);
    theme::section_label(ui, "Fit");
    changed |= dim_edit(ui, "Clearance beside (mm)", &mut l.clearance, bufs, "clearance", vars);
    changed |= dim_edit(ui, "Gap above (mm)", &mut l.gap, bufs, "gap", vars);
    if let Ok([w, h, gw, gd]) = l.sizes(vars) {
        let mm = |x: f64| format!("{}", (x * 1e6).round() / 1e6);
        ui.weak(format!("Lip {} wide, {} high. Groove {} wide, {} deep.", mm(w), mm(h), mm(gw), mm(gd)));
    }
    ui.weak("Give the other half the same numbers, with Make set the other way.");
    ui.add_space(4.0);
    ui.label(match l.faces.len() {
        0 => "No rim face picked.".to_string(),
        1 => "1 rim face.".to_string(),
        n => format!("{n} rim faces."),
    });
    ui.weak("Click the flat rim faces in the graphics area to add or remove them.");
    changed
}

/// A dimension field whose text starts as the dimension's own.
fn dim_edit(
    ui: &mut egui::Ui,
    label: &str,
    dim: &mut Dim,
    bufs: &mut HashMap<&'static str, String>,
    key: &'static str,
    vars: &std::collections::BTreeMap<String, f64>,
) -> bool {
    let text = dim.text();
    AnvilApp::dim_field(ui, label, dim, bufs.entry(key).or_insert(text), vars)
}

/// A body's name as the tree shows it: its feature's name, with `[n]` when that
/// feature left several bodies.
/// The printer settings in the Check Design window. Returns true when one changed.
fn print_settings_ui(ui: &mut egui::Ui, process: dfm::Process, s: &mut dfm::PrintSettings) -> bool {
    let mut changed = false;
    egui::Grid::new("print_settings").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
        let name = ui.label("Build direction").id;
        let current = BUILD_DIRECTIONS.iter().find(|(v, _)| *v == s.up).map_or("Custom", |d| d.1);
        egui::ComboBox::from_id_salt("print_up")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for (v, label) in BUILD_DIRECTIONS {
                    changed |= ui.selectable_value(&mut s.up, v, label).changed();
                }
            })
            .response
            .labelled_by(name);
        ui.end_row();
        let mut length = |ui: &mut egui::Ui, label: &str, v: &mut f64, lo: f64, hi: f64| {
            ui.label(label);
            let drag = egui::DragValue::new(v).range(lo..=hi).speed(0.01).max_decimals(3).suffix(" mm");
            changed |= ui.add(drag).changed();
            ui.end_row();
        };
        length(ui, "Layer height", &mut s.layer, 0.01, 1.0);
        if let Some(n) = s.nozzle.as_mut() {
            length(ui, "Nozzle", n, 0.1, 2.0);
        }
        length(ui, "Thinnest wall", &mut s.min_wall, 0.05, 10.0);
        length(ui, "Smallest hole", &mut s.min_hole, 0.05, 20.0);
        if let Some(a) = s.overhang.as_mut() {
            ui.label("Overhang limit");
            let drag = egui::DragValue::new(a)
                .range(0.0..=89.0)
                .speed(0.5)
                .max_decimals(1)
                .suffix("° from vertical");
            changed |= ui.add(drag).changed();
            ui.end_row();
        }
    });
    ui.horizontal(|ui| {
        if process == dfm::Process::Sls {
            ui.weak("The powder bed holds overhangs up, so none need supports.");
        }
        if ui.button("Printer defaults").on_hover_text("Reset the limits for this kind of printer").clicked()
        {
            *s = dfm::PrintSettings { up: s.up, ..dfm::PrintSettings::defaults(process) };
            changed = true;
        }
    });
    changed
}

fn body_label(all: &[BodyRef], names: &HashMap<u32, String>, b: BodyRef) -> String {
    let name = names.get(&b.feature).cloned().unwrap_or_else(|| format!("#{}", b.feature));
    if all.iter().filter(|x| x.feature == b.feature).count() > 1 {
        format!("{name}[{}]", b.index)
    } else {
        name
    }
}

/// Check boxes choosing bodies; with `all_when_empty`, an empty list means every body.
fn body_checks(
    ui: &mut egui::Ui,
    chosen: &mut Vec<BodyRef>,
    all: &[BodyRef],
    names: &HashMap<u32, String>,
    all_when_empty: bool,
) -> bool {
    let mut changed = false;
    ui.label(if all_when_empty && chosen.is_empty() { "Bodies: all" } else { "Bodies:" });
    for b in all {
        let mut on = chosen.contains(b);
        if ui.checkbox(&mut on, body_label(all, names, *b)).changed() {
            if on {
                chosen.push(*b);
            } else {
                chosen.retain(|x| x != b);
            }
            changed = true;
        }
    }
    changed
}

/// A command button that opens a menu of commands; returns the one chosen.
fn command_menu(ui: &mut egui::Ui, icon: Icon, label: &str, items: &[(Icon, &str)]) -> Option<usize> {
    let resp = theme::command_button(ui, icon, label, None);
    let id = ui.make_persistent_id(("command-menu", label));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    let pal = Palette::of(ui);
    let mut picked = None;
    egui::popup_below_widget(ui, id, &resp, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(200.0);
        for (i, (ic, text)) in items.iter().enumerate() {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::hover());
                theme::paint_icon(ui.painter(), r, *ic, pal.text, pal.accent);
                if ui.selectable_label(false, *text).clicked() {
                    picked = Some(i);
                }
            });
        }
    });
    picked
}

fn toggle_face(list: &mut Vec<FaceId>, f: FaceId) {
    match list.iter().position(|x| *x == f) {
        Some(i) => {
            list.remove(i);
        }
        None => list.push(f),
    }
}

fn op_combo(ui: &mut egui::Ui, op: &mut BodyOp) -> bool {
    let mut changed = false;
    egui::ComboBox::from_label("Operation")
        .selected_text(if *op == BodyOp::Boss { "Boss" } else { "Cut" })
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(op, BodyOp::Boss, "Boss").changed();
            changed |= ui.selectable_value(op, BodyOp::Cut, "Cut").changed();
        });
    changed
}

/// One direction of an extrusion: its end condition, depth and target. A target is
/// taken from the selected plane or face, or the point where a face was clicked.
#[allow(clippy::too_many_arguments)]
fn end_editor(
    ui: &mut egui::Ui,
    title: &str,
    end: &mut EndCondition,
    depth: &mut Dim,
    target: &mut Option<EndTarget>,
    choices: &[EndCondition],
    bufs: &mut HashMap<&'static str, String>,
    key: &'static str,
    vars: &std::collections::BTreeMap<String, f64>,
    sel_plane: Option<PlaneRef>,
    sel_point: Option<PointRef>,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_label(title).selected_text(end.label()).show_ui(ui, |ui| {
        for c in choices {
            changed |= ui.selectable_value(end, *c, c.label()).changed();
        }
    });
    if end.uses_depth() {
        let label = if *end == EndCondition::OffsetFromSurface { "Offset (mm)" } else { "Depth (mm)" };
        changed |= dim_edit(ui, label, depth, bufs, key, vars);
    }
    if end.needs_target() {
        ui.label(format!(
            "Up to: {}",
            target.as_ref().map(|t| t.label()).unwrap_or_else(|| "nothing chosen".into())
        ));
        let wants_point = *end == EndCondition::UpToVertex;
        match (wants_point, sel_plane, sel_point) {
            (true, _, Some(p)) => {
                if ui.button("Use the point clicked on the model").clicked() {
                    *target = Some(EndTarget::Point(p));
                    changed = true;
                }
            }
            (false, Some(p), _) => {
                if ui.button("Use the selected plane or face").clicked() {
                    *target = Some(EndTarget::Plane { plane: p, reverse_offset: false, translate: false });
                    changed = true;
                }
            }
            _ => {
                ui.weak(if wants_point {
                    "Click a point on the model first."
                } else {
                    "Select a plane or flat face first."
                });
            }
        }
        if let (EndCondition::OffsetFromSurface, Some(EndTarget::Plane { reverse_offset, translate, .. })) =
            (*end, target)
        {
            changed |= ui.checkbox(reverse_offset, "Reverse offset").changed();
            changed |= ui.checkbox(translate, "Translate surface").changed();
        }
    }
    changed
}

fn draft_editor(
    ui: &mut egui::Ui,
    draft: &mut Option<Draft>,
    bufs: &mut HashMap<&'static str, String>,
    key: &'static str,
    vars: &std::collections::BTreeMap<String, f64>,
) -> bool {
    let mut changed = false;
    let mut on = draft.is_some();
    if ui.checkbox(&mut on, "Draft").changed() {
        *draft = on.then_some(Draft { angle: Dim::Value(5.0), outward: false });
        changed = true;
    }
    if let Some(d) = draft {
        changed |= dim_edit(ui, "Draft angle (deg)", &mut d.angle, bufs, key, vars);
        changed |= ui.checkbox(&mut d.outward, "Draft outward").changed();
    }
    changed
}

fn thin_editor(
    ui: &mut egui::Ui,
    thin: &mut Option<ThinWall>,
    bufs: &mut HashMap<&'static str, String>,
    vars: &std::collections::BTreeMap<String, f64>,
    caps: bool,
) -> bool {
    let mut changed = false;
    let mut on = thin.is_some();
    if ui.checkbox(&mut on, "Thin feature").changed() {
        *thin = on.then(|| ThinWall::new(1.0));
        changed = true;
    }
    let Some(w) = thin else { return changed };
    egui::ComboBox::from_label("Wall").selected_text(w.kind.label()).show_ui(ui, |ui| {
        for k in ThinKind::ALL {
            changed |= ui.selectable_value(&mut w.kind, k, k.label()).changed();
        }
    });
    changed |= dim_edit(ui, "Thickness (mm)", &mut w.thickness, bufs, "thick", vars);
    if w.kind == ThinKind::TwoDirection {
        changed |= dim_edit(ui, "Thickness 2 (mm)", &mut w.thickness2, bufs, "thick2", vars);
    }
    if w.kind == ThinKind::OneDirection {
        changed |= ui.checkbox(&mut w.reverse, "Other side").changed();
    }
    let mut round = w.fillet.is_some();
    if ui.checkbox(&mut round, "Round corners").changed() {
        w.fillet = round.then_some(Dim::Value(1.0));
        changed = true;
    }
    if let Some(r) = &mut w.fillet {
        changed |= dim_edit(ui, "Inside radius (mm)", r, bufs, "round", vars);
    }
    if caps {
        let mut cap = w.cap.is_some();
        if ui.checkbox(&mut cap, "Cap ends").changed() {
            w.cap = cap.then_some(Dim::Value(1.0));
            changed = true;
        }
        if let Some(c) = &mut w.cap {
            changed |= dim_edit(ui, "Cap thickness (mm)", c, bufs, "cap", vars);
        }
    }
    changed
}

/// The hole a new Hole command makes: a through clearance hole for an M6 screw.
fn default_hole(sketch: u32) -> HoleFeature {
    HoleFeature::standard(sketch, 0, hole::Standard::IsoMetric, "M6", hole::Fit::Normal).unwrap_or(
        HoleFeature {
            sketch,
            kind: HoleKind::Simple,
            diameter: Dim::Value(6.6),
            end: HoleEnd::ThroughAll,
            depth: Dim::Value(18.0),
            drill_angle: Some(Dim::Value(hole::DRILL_ANGLE)),
            near_sink: None,
            reverse: false,
            size: None,
        },
    )
}

/// The area-weighted middle of a face of the faceted body.
fn face_centroid(body: &anvil_kernel::Solid, face: FaceId) -> Vec3 {
    let (mut sum, mut area) = (Vec3::ZERO, 0.0);
    for p in body.face_polygons(face) {
        for i in 1..p.verts.len().saturating_sub(1) {
            let (a, b, c) = (p.verts[0], p.verts[i], p.verts[i + 1]);
            let w = (b - a).cross(c - a).length();
            sum += (a + b + c) * (w / 3.0);
            area += w;
        }
    }
    if area > 0.0 {
        sum * (1.0 / area)
    } else {
        Vec3::ZERO
    }
}

/// Text buffers for the hole editor's dimension fields.
fn hole_bufs(h: &HoleFeature) -> HashMap<&'static str, String> {
    let mut b = HashMap::new();
    b.insert("diameter", h.diameter.text());
    b.insert("depth", h.depth.text());
    if let Some(a) = &h.drill_angle {
        b.insert("drill_angle", a.text());
    }
    if let Some(s) = &h.near_sink {
        b.insert("near_diameter", s.diameter.text());
        b.insert("near_angle", s.angle.text());
    }
    match &h.kind {
        HoleKind::Simple => {}
        HoleKind::Counterbore { diameter, depth } => {
            b.insert("cb_diameter", diameter.text());
            b.insert("cb_depth", depth.text());
        }
        HoleKind::Countersink(s) => {
            b.insert("cs_diameter", s.diameter.text());
            b.insert("cs_angle", s.angle.text());
        }
        HoleKind::Tapped { major, pitch, thread_depth } => {
            b.insert("major", major.text());
            b.insert("pitch", pitch.text());
            b.insert("thread_depth", thread_depth.text());
        }
    }
    b
}

/// The hole's property panel: type, standard size, dimensions, end and options.
fn hole_editor(
    ui: &mut egui::Ui,
    h: &mut HoleFeature,
    bufs: &mut HashMap<&'static str, String>,
    vars: &std::collections::BTreeMap<String, f64>,
    points: usize,
    edit_positions: &mut bool,
) -> bool {
    use hole::{Fit, Standard};
    let mut changed = false;
    let mut resized = false;
    let current = h.kind.index();
    egui::ComboBox::from_label("Hole type").selected_text(h.kind.label()).show_ui(ui, |ui| {
        for (i, label) in HoleKind::LABELS.iter().enumerate() {
            if ui.selectable_label(current == i, *label).clicked() && current != i {
                h.set_kind(i);
                resized = true;
            }
        }
    });

    // Standard, size and fit fill the dimensions below; any of them can then be changed.
    let standard = h.size.as_ref().map(|z| z.standard).unwrap_or_default();
    let mut pick: Option<(Standard, String, Fit)> = None;
    egui::ComboBox::from_label("Standard").selected_text(standard.label()).show_ui(ui, |ui| {
        for st in Standard::ALL {
            if ui.selectable_label(st == standard, st.label()).clicked() && st != standard {
                if let Some(first) = st.sizes().first() {
                    pick = Some((st, first.name.to_string(), Fit::Normal));
                }
            }
        }
    });
    let size_name = h.size.as_ref().map(|z| z.size.clone()).unwrap_or_else(|| "Custom".into());
    let fit = h.size.as_ref().map(|z| z.fit).unwrap_or_default();
    egui::ComboBox::from_label("Size").selected_text(&size_name).show_ui(ui, |ui| {
        for sz in standard.sizes() {
            if ui.selectable_label(sz.name == size_name, sz.name).clicked() && sz.name != size_name {
                pick = Some((standard, sz.name.to_string(), fit));
            }
        }
    });
    if !matches!(h.kind, HoleKind::Tapped { .. }) && h.size.is_some() {
        egui::ComboBox::from_label("Fit").selected_text(fit.label()).show_ui(ui, |ui| {
            for f in Fit::ALL {
                if ui.selectable_label(f == fit, f.label()).clicked() && f != fit {
                    pick = Some((standard, size_name.clone(), f));
                }
            }
        });
    }
    if let Some((st, size, fit)) = pick {
        if let Some(mut n) = HoleFeature::standard(h.sketch, h.kind.index(), st, &size, fit) {
            // Keep the placement choices; take the standard's sizes.
            n.reverse = h.reverse;
            if !matches!(h.kind, HoleKind::Tapped { .. }) {
                n.end = h.end;
                n.depth = h.depth.clone();
            }
            n.near_sink = h.near_sink.as_ref().and(n.near_sink.clone().or_else(|| default_near_sink(&n)));
            *h = n;
            resized = true;
        }
    }

    ui.add_space(4.0);
    let label = if matches!(h.kind, HoleKind::Tapped { .. }) { "Tap drill (mm)" } else { "Diameter (mm)" };
    let field =
        |ui: &mut egui::Ui,
         label: &str,
         dim: &mut Dim,
         key: &'static str,
         bufs: &mut HashMap<&'static str, String>| { dim_edit(ui, label, dim, bufs, key, vars) };
    let mut typed = field(ui, label, &mut h.diameter, "diameter", bufs);
    match &mut h.kind {
        HoleKind::Simple => {}
        HoleKind::Counterbore { diameter, depth } => {
            typed |= field(ui, "Counterbore diameter (mm)", diameter, "cb_diameter", bufs);
            typed |= field(ui, "Counterbore depth (mm)", depth, "cb_depth", bufs);
        }
        HoleKind::Countersink(s) => {
            typed |= field(ui, "Countersink diameter (mm)", &mut s.diameter, "cs_diameter", bufs);
            typed |= field(ui, "Countersink angle (deg)", &mut s.angle, "cs_angle", bufs);
        }
        HoleKind::Tapped { major, pitch, thread_depth } => {
            typed |= field(ui, "Thread diameter (mm)", major, "major", bufs);
            typed |= field(ui, "Pitch (mm)", pitch, "pitch", bufs);
            typed |= field(ui, "Thread depth (mm)", thread_depth, "thread_depth", bufs);
            ui.weak("The thread is recorded on the hole; the solid shows the tap drill.");
        }
    }

    ui.add_space(4.0);
    egui::ComboBox::from_label("End condition").selected_text(h.end.label()).show_ui(ui, |ui| {
        for e in HoleEnd::ALL {
            changed |= ui.selectable_value(&mut h.end, e, e.label()).changed();
        }
    });
    if h.end == HoleEnd::Blind {
        typed |= field(ui, "Depth to shoulder (mm)", &mut h.depth, "depth", bufs);
        let mut point = h.drill_angle.is_some();
        if ui.checkbox(&mut point, "Drill point").changed() {
            h.drill_angle = point.then_some(Dim::Value(hole::DRILL_ANGLE));
            bufs.insert("drill_angle", hole::DRILL_ANGLE.to_string());
            changed = true;
        }
        if let Some(a) = &mut h.drill_angle {
            typed |= field(ui, "Drill point angle (deg)", a, "drill_angle", bufs);
        }
    }
    if !matches!(h.kind, HoleKind::Countersink(_)) {
        let mut near = h.near_sink.is_some();
        if ui.checkbox(&mut near, "Near-side countersink").changed() {
            h.near_sink = if near { default_near_sink(h) } else { None };
            resized = true;
        }
        if let Some(s) = &mut h.near_sink {
            typed |= field(ui, "Countersink diameter (mm)", &mut s.diameter, "near_diameter", bufs);
            typed |= field(ui, "Countersink angle (deg)", &mut s.angle, "near_angle", bufs);
        }
    }
    changed |= ui.checkbox(&mut h.reverse, "Reverse direction").changed();
    // A size typed over by hand is no longer the standard's.
    if typed {
        if let Some(z) = &mut h.size {
            z.size = format!("{} (custom)", z.size.trim_end_matches(" (custom)"));
        }
    }

    ui.add_space(4.0);
    ui.label(match points {
        1 => "1 hole, at the sketch's point.".to_string(),
        n => format!("{n} holes, one at each of the sketch's points."),
    });
    if ui.button("Edit positions").clicked() {
        *edit_positions = true;
    }
    if resized {
        *bufs = hole_bufs(h);
    }
    changed || typed || resized
}

/// A near-side countersink a little wider than the bore it opens.
fn default_near_sink(h: &HoleFeature) -> Option<hole::Sink> {
    let bore = match &h.kind {
        HoleKind::Counterbore { diameter: Dim::Value(d), .. } => *d,
        HoleKind::Tapped { major: Dim::Value(m), .. } => *m,
        _ => match h.diameter {
            Dim::Value(d) => d,
            Dim::Expr(_) => 6.0,
        },
    };
    let angle = h.size.as_ref().map_or(hole::CSINK_ANGLE, |z| z.standard.csink_angle());
    Some(hole::Sink { diameter: Dim::Value(bore + 1.0), angle: Dim::Value(angle) })
}

/// The boss a new Fastener Boss command makes: an M3 heat-set insert boss.
fn default_boss(sketch: u32) -> FastenerBossFeature {
    use fastener_boss::Fastening;
    FastenerBossFeature::sized(sketch, Fastening::Insert, hole::Standard::IsoMetric, "M3").unwrap_or(
        FastenerBossFeature {
            sketch,
            diameter: Dim::Value(7.2),
            end: BossEnd::Height,
            height: Dim::Value(fastener_boss::DEFAULT_HEIGHT),
            target: None,
            gap: Dim::Value(0.0),
            draft: Dim::Value(fastener_boss::DEFAULT_DRAFT),
            hole_diameter: Dim::Value(4.0),
            hole_depth: Some(Dim::Value(6.7)),
            hole_draft: Dim::Value(0.0),
            reverse: false,
            size: None,
        },
    )
}

/// Text buffers for the fastener boss editor's dimension fields.
fn boss_bufs(b: &FastenerBossFeature) -> HashMap<&'static str, String> {
    let mut m = HashMap::new();
    m.insert("diameter", b.diameter.text());
    m.insert("height", b.height.text());
    m.insert("gap", b.gap.text());
    m.insert("draft", b.draft.text());
    m.insert("hole_diameter", b.hole_diameter.text());
    if let Some(d) = &b.hole_depth {
        m.insert("hole_depth", d.text());
    }
    m.insert("hole_draft", b.hole_draft.text());
    m
}

/// The fastener boss's property panel: fastening and size, the boss, its height and its
/// hole.
fn boss_editor(
    ui: &mut egui::Ui,
    b: &mut FastenerBossFeature,
    bufs: &mut HashMap<&'static str, String>,
    vars: &std::collections::BTreeMap<String, f64>,
    points: usize,
    edit_positions: &mut bool,
    sel_plane: Option<PlaneRef>,
) -> bool {
    use fastener_boss::Fastening;
    use hole::Standard;
    let mut changed = false;
    let mut resized = false;

    // Fastening, standard and size fill the diameters and hole depth; any of them can then
    // be typed over.
    let fastening = b.size.as_ref().map(|z| z.fastening).unwrap_or_default();
    let standard = b.size.as_ref().map(|z| z.standard).unwrap_or_default();
    let size_name = b.size.as_ref().map(|z| z.size.clone()).unwrap_or_else(|| "Custom".into());
    let mut pick: Option<(Fastening, Standard, String)> = None;
    let first = |f: Fastening, st: Standard| f.size_names(st).first().map(|s| s.to_string());
    egui::ComboBox::from_label("For").selected_text(fastening.label()).show_ui(ui, |ui| {
        for f in Fastening::ALL {
            if ui.selectable_label(f == fastening, f.label()).clicked() && f != fastening {
                // Keep the thread size when the other table has it.
                let same = size_name.trim_end_matches(" (custom)");
                let name = if f.size_names(standard).contains(&same) {
                    Some(same.to_string())
                } else {
                    first(f, standard)
                };
                pick = name.map(|n| (f, standard, n));
            }
        }
    });
    egui::ComboBox::from_label("Standard").selected_text(standard.label()).show_ui(ui, |ui| {
        for st in Standard::ALL {
            if ui.selectable_label(st == standard, st.label()).clicked() && st != standard {
                pick = first(fastening, st).map(|n| (fastening, st, n));
            }
        }
    });
    egui::ComboBox::from_label("Size").selected_text(&size_name).show_ui(ui, |ui| {
        for name in fastening.size_names(standard) {
            if ui.selectable_label(name == size_name, name).clicked() && name != size_name {
                pick = Some((fastening, standard, name.to_string()));
            }
        }
    });
    if let Some((f, st, name)) = pick {
        resized = b.set_size(f, st, &name);
    }
    if fastening == Fastening::Screw {
        ui.weak("The hole starts at the tap drill. Check the screw maker's pilot hole for your plastic.");
    }

    ui.add_space(4.0);
    let field =
        |ui: &mut egui::Ui,
         label: &str,
         dim: &mut Dim,
         key: &'static str,
         bufs: &mut HashMap<&'static str, String>| { dim_edit(ui, label, dim, bufs, key, vars) };
    let mut typed = field(ui, "Diameter at top (mm)", &mut b.diameter, "diameter", bufs);
    egui::ComboBox::from_label("End condition").selected_text(b.end.label()).show_ui(ui, |ui| {
        for e in BossEnd::ALL {
            changed |= ui.selectable_value(&mut b.end, e, e.label()).changed();
        }
    });
    match b.end {
        BossEnd::Height => changed |= field(ui, "Height (mm)", &mut b.height, "height", bufs),
        BossEnd::UpToFace => {
            ui.label(format!(
                "Up to: {}",
                b.target.as_ref().map(|t| t.label()).unwrap_or_else(|| "nothing chosen".into())
            ));
            match sel_plane {
                Some(p) => {
                    if ui.button("Use the selected plane or face").clicked() {
                        b.target = Some(p);
                        changed = true;
                    }
                }
                None => {
                    ui.weak("Select the plane or flat face the top of the boss meets.");
                }
            }
            changed |= field(ui, "Gap (mm)", &mut b.gap, "gap", bufs);
        }
    }
    changed |= field(ui, "Draft (deg)", &mut b.draft, "draft", bufs);

    ui.add_space(4.0);
    typed |= field(ui, "Hole diameter (mm)", &mut b.hole_diameter, "hole_diameter", bufs);
    let mut to_base = b.hole_depth.is_none();
    if ui.checkbox(&mut to_base, "Hole down to the base").changed() {
        b.hole_depth = if to_base {
            None
        } else {
            let depth = b
                .size
                .as_ref()
                .filter(|z| z.fastening == Fastening::Insert)
                .and_then(|z| fastener_boss::insert(z.standard, z.size.trim_end_matches(" (custom)")));
            Some(Dim::Value(depth.map_or(fastener_boss::DEFAULT_HEIGHT / 2.0, |i| i.hole_depth())))
        };
        resized = true;
    }
    if let Some(d) = &mut b.hole_depth {
        typed |= field(ui, "Hole depth from top (mm)", d, "hole_depth", bufs);
    }
    changed |= field(ui, "Hole draft (deg)", &mut b.hole_draft, "hole_draft", bufs);
    changed |= ui.checkbox(&mut b.reverse, "Reverse direction").changed();
    // A size typed over by hand is no longer the table's.
    if typed {
        if let Some(z) = &mut b.size {
            z.size = format!("{} (custom)", z.size.trim_end_matches(" (custom)"));
        }
    }

    ui.add_space(4.0);
    ui.label(match points {
        1 => "1 boss, at the sketch's point.".to_string(),
        n => format!("{n} bosses, one at each of the sketch's points."),
    });
    if ui.button("Edit positions").clicked() {
        *edit_positions = true;
    }
    if resized {
        *bufs = boss_bufs(b);
    }
    changed || typed || resized
}

/// The way a hook placed at `at` points, degrees in its sketch: along whichever sketch
/// axis runs most nearly from the face's `middle` to `at`, so it hooks over the nearer
/// edge. 0 when `at` is the middle.
fn outward(middle: Vec2, at: Vec2) -> f64 {
    let d = at - middle;
    if d.length() < 1e-9 {
        0.0
    } else if d.x.abs() >= d.y.abs() {
        if d.x >= 0.0 {
            0.0
        } else {
            180.0
        }
    } else if d.y >= 0.0 {
        90.0
    } else {
        270.0
    }
}

/// Text buffers for the snap hook editor's dimension fields.
fn hook_bufs(h: &SnapHookFeature) -> HashMap<&'static str, String> {
    let mut m = HashMap::new();
    m.insert("direction", h.direction.text());
    m.insert("length", h.length.text());
    m.insert("root", h.root_thickness.text());
    m.insert("tip", h.tip_thickness.text());
    m.insert("width", h.width.text());
    m.insert("overhang", h.overhang.text());
    m.insert("insertion", h.insertion_angle.text());
    m.insert("retention", h.retention_angle.text());
    m.insert("lip", h.lip.text());
    m
}

/// The snap hook's property panel: its direction, the arm, the hook, and the strain at
/// the root against the part's material.
fn hook_editor(
    ui: &mut egui::Ui,
    h: &mut SnapHookFeature,
    bufs: &mut HashMap<&'static str, String>,
    vars: &std::collections::BTreeMap<String, f64>,
    points: usize,
    edit_positions: &mut bool,
    material: Option<&Material>,
) -> bool {
    use snap_hook::StrainVerdict;
    let mut changed = false;
    let mut field = |ui: &mut egui::Ui, label: &str, dim: &mut Dim, key: &'static str| {
        changed |= dim_edit(ui, label, dim, bufs, key, vars);
    };
    field(ui, "Direction (deg)", &mut h.direction, "direction");
    ui.add_space(4.0);
    field(ui, "Length (mm)", &mut h.length, "length");
    field(ui, "Root thickness (mm)", &mut h.root_thickness, "root");
    field(ui, "Tip thickness (mm)", &mut h.tip_thickness, "tip");
    field(ui, "Width (mm)", &mut h.width, "width");
    ui.add_space(4.0);
    field(ui, "Overhang (mm)", &mut h.overhang, "overhang");
    field(ui, "Insertion angle (deg)", &mut h.insertion_angle, "insertion");
    field(ui, "Retention angle (deg)", &mut h.retention_angle, "retention");
    field(ui, "Lip height (mm)", &mut h.lip, "lip");
    changed |= ui.checkbox(&mut h.reverse, "Reverse direction").changed();
    ui.weak("A retention angle of 90 holds for good; below 90 the hook can be pulled out again.");

    ui.add_space(4.0);
    match h.resolve(vars) {
        Ok(section) => {
            let check = snap_hook::StrainCheck::new(&section, material);
            let pal = Palette::of(ui);
            let color = match check.verdict() {
                StrainVerdict::Repeated => pal.ok,
                StrainVerdict::Once => pal.warning,
                StrainVerdict::TooMuch => pal.error,
                StrainVerdict::Unknown => ui.visuals().text_color(),
            };
            ui.colored_label(color, check.summary());
            ui.weak("Fillet the root edges: a sharp root gathers stress the strain above leaves out.");
        }
        Err(_) => {
            ui.weak("The strain at the root shows once the hook's dimensions can be built.");
        }
    }

    ui.add_space(4.0);
    ui.label(match points {
        1 => "1 hook, at the sketch's point.".to_string(),
        n => format!("{n} hooks, one at each of the sketch's points."),
    });
    if ui.button("Edit positions").clicked() {
        *edit_positions = true;
    }
    changed
}

/// The sketch tools, in the order the sketch panel lists them.
const SKETCH_TOOLS: [Tool; 38] = [
    Tool::Select,
    Tool::Line,
    Tool::Centerline,
    Tool::Rectangle,
    Tool::CenterRectangle,
    Tool::Rectangle3Corner,
    Tool::Rectangle3Center,
    Tool::Parallelogram,
    Tool::StraightSlot,
    Tool::CenterSlot,
    Tool::ArcSlot3,
    Tool::CenterArcSlot,
    Tool::Polygon,
    Tool::Circle,
    Tool::PerimeterCircle,
    Tool::Ellipse,
    Tool::PartialEllipse,
    Tool::Spline,
    Tool::ControlSpline,
    Tool::Arc,
    Tool::TangentArc,
    Tool::Arc3,
    Tool::Point,
    Tool::Text,
    Tool::Dimension,
    Tool::Fillet,
    Tool::Chamfer,
    Tool::Trim,
    Tool::Extend,
    Tool::Split,
    Tool::Offset,
    Tool::Mirror,
    Tool::LinearPattern,
    Tool::CircularPattern,
    Tool::Move,
    Tool::Copy,
    Tool::Rotate,
    Tool::Scale,
];

fn tool_icon(t: Tool) -> Icon {
    match t {
        Tool::Select => Icon::Select,
        Tool::Line => Icon::Line,
        Tool::Centerline => Icon::Centerline,
        Tool::Rectangle => Icon::Rectangle,
        Tool::CenterRectangle => Icon::CenterRectangle,
        Tool::Rectangle3Corner => Icon::Rectangle3Corner,
        Tool::Rectangle3Center => Icon::Rectangle3Center,
        Tool::Parallelogram => Icon::Parallelogram,
        Tool::StraightSlot => Icon::StraightSlot,
        Tool::CenterSlot => Icon::CenterSlot,
        Tool::ArcSlot3 => Icon::ArcSlot3,
        Tool::CenterArcSlot => Icon::CenterArcSlot,
        Tool::Polygon => Icon::Polygon,
        Tool::Circle => Icon::Circle,
        Tool::PerimeterCircle => Icon::PerimeterCircle,
        Tool::Ellipse => Icon::Ellipse,
        Tool::PartialEllipse => Icon::PartialEllipse,
        Tool::Spline => Icon::Spline,
        Tool::ControlSpline => Icon::ControlSpline,
        Tool::Arc => Icon::Arc,
        Tool::TangentArc => Icon::TangentArc,
        Tool::Arc3 => Icon::Arc3,
        Tool::Point => Icon::Point,
        Tool::Text => Icon::Text,
        Tool::Dimension => Icon::Dimension,
        Tool::Fillet => Icon::SketchFillet,
        Tool::Chamfer => Icon::SketchChamfer,
        Tool::Trim => Icon::Trim,
        Tool::Extend => Icon::Extend,
        Tool::Split => Icon::Split,
        Tool::Offset => Icon::Offset,
        Tool::Mirror => Icon::Mirror,
        Tool::LinearPattern => Icon::SketchLinearPattern,
        Tool::CircularPattern => Icon::SketchCircularPattern,
        Tool::Move => Icon::Move,
        Tool::Copy => Icon::Copy,
        Tool::Rotate => Icon::Rotate,
        Tool::Scale => Icon::Scale,
    }
}

/// A command-bar button for a family of sketch tools (sketch-entities.md, "Tool families
/// and the property panel"): it shows the family's last-used tool, and the narrow arrow
/// beside it opens a menu of the others.
fn tool_family_button(ui: &mut egui::Ui, s: &mut SketchSession, family: &[Tool]) {
    let active = family.contains(&s.tool);
    let shown = if active { s.tool } else { s.family_tool(family) };
    if theme::command_button(ui, tool_icon(shown), shown.bar_label(), Some(active))
        .on_hover_text(shown.label())
        .clicked()
    {
        s.set_tool(shown);
    }
    if family.len() < 2 {
        return;
    }
    let pal = Palette::of(ui);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(10.0, 54.0), Sense::click());
    let name = format!("More {} tools", family[0].label());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
    let ink = if resp.hovered() { pal.text } else { pal.text_weak };
    let c = egui::pos2(rect.center().x, rect.top() + 20.0);
    ui.painter().add(egui::Shape::convex_polygon(
        vec![c + egui::vec2(-3.5, -2.0), c + egui::vec2(3.5, -2.0), c + egui::vec2(0.0, 2.5)],
        ink,
        Stroke::NONE,
    ));
    let id = ui.make_persistent_id(("sketch-tool-family", family[0].label()));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(ui, id, &resp, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(220.0);
        for &t in family {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::hover());
                theme::paint_icon(ui.painter(), r, tool_icon(t), pal.text, pal.accent);
                if ui.selectable_label(s.tool == t, t.label()).clicked() {
                    s.set_tool(t);
                }
            });
        }
    });
}

/// The title of a panel in the left pane: an icon and a name, over a rule.
fn panel_title(ui: &mut egui::Ui, ic: Icon, title: &str) {
    let pal = Palette::of(ui);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::hover());
        theme::paint_icon(ui.painter(), r, ic, pal.text, pal.accent);
        ui.label(RichText::new(title).size(16.0).strong());
    });
    ui.add_space(2.0);
    ui.separator();
}

/// The rollback bar: features below it are not built.
fn rollback_bar(ui: &mut egui::Ui) {
    let pal = Palette::of(ui);
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), Sense::hover());
    let bar = r.shrink2(egui::vec2(4.0, 2.5));
    ui.painter().rect_filled(bar, 2.0, pal.accent);
    ui.painter().circle_filled(bar.left_center(), 4.0, pal.accent);
}

impl AnvilApp {
    /// Runs one UI frame. Separate from `eframe::App::update` so tests can drive it.
    pub fn frame(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.is_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(PendingAction::Exit);
        }
        if self.allow_close && self.screenshot.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.autosave_tick(ctx);
        self.assembly_tick(ctx);
        self.component_files_tick(ctx);

        let title = self.title();
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        self.poll_config(ctx);
        self.poll_3d_mouse(ctx);
        self.user_keys(ctx);
        self.shortcuts(ctx);

        let pal = Palette::for_ctx(ctx, self.dark);
        let chrome = |m: egui::Margin| egui::Frame::NONE.fill(pal.chrome).inner_margin(m);
        egui::TopBottomPanel::top("menu")
            .frame(chrome(egui::Margin::symmetric(8, 3)))
            .show_separator_line(false)
            .show(ctx, |ui| {
                self.menu_bar(ui);
            });
        egui::TopBottomPanel::top("commands")
            .frame(chrome(egui::Margin { left: 8, right: 8, top: 0, bottom: 2 }))
            .show(ctx, |ui| {
                self.command_manager(ui);
            });
        egui::TopBottomPanel::bottom("status").frame(chrome(egui::Margin::symmetric(10, 4))).show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    let bad = !self.state.errors.is_empty() || !self.state.variable_errors.is_empty();
                    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, if bad { pal.error } else { pal.ok });
                    ui.label(RichText::new(&self.status).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::Frame::NONE
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(4)
                            .inner_margin(egui::Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(RichText::new("MMGS").size(11.5).color(pal.text_weak))
                                    .on_hover_text("Units: millimetre, gram, second");
                            });
                        if self.doc.configurations.len() > 1 {
                            ui.label(RichText::new(self.doc.active_configuration_name()).size(12.5))
                                .on_hover_text("The active configuration");
                        }
                        if let Some(s) = &self.sketch {
                            ui.separator();
                            ui.label(RichText::new(s.status.status_text()).size(12.5));
                            ui.label(RichText::new("Editing sketch").size(12.5).color(pal.accent));
                        }
                    });
                });
            },
        );
        egui::SidePanel::left("tree")
            .resizable(true)
            .default_width(270.0)
            .frame(egui::Frame::NONE.fill(pal.panel).inner_margin(egui::Margin {
                left: 10,
                right: 8,
                top: 12,
                bottom: 8,
            }))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.in_drawing() {
                        self.drawing_tree(ui);
                    } else if self.in_assembly() {
                        self.assembly_tree(ui);
                    } else if self.sketch.is_some() {
                        self.sketch_manager(ui);
                    } else if self.editor.is_some() {
                        self.property_manager(ui);
                    } else {
                        self.manager_tabs(ui);
                        match self.cfg.manager {
                            Manager::Features => self.feature_tree(ui),
                            Manager::Configurations => self.configuration_manager(ui),
                        }
                    }
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            if self.in_drawing() {
                self.drawing_viewport(ui);
            } else {
                self.viewport(ui);
            }
        });
        self.windows(ctx);
        self.bom_window(ctx);
        self.config_windows(ctx);
        self.command_palette(ctx);
        self.commit_if_changed();
        self.drawing_commit();
        self.handle_screenshot(ctx);
    }
}

impl eframe::App for AnvilApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    /// Only a clean exit gets here: the user saved, or chose not to.
    fn on_exit(&mut self) {
        self.finish_recovery();
    }
}

/// Why a feature failed, in a feature's editor: what went wrong and what to try, with any
/// technical detail folded away under Details.
fn feature_error(ui: &mut egui::Ui, e: &anvil_model::FeatureError) {
    let pal = Palette::of(ui);
    ui.add_space(4.0);
    ui.colored_label(pal.error, format!("{} could not be built: {}.", e.feature, e.cause));
    ui.label(&e.suggestion);
    if let Some(marked) = marked_in_view(e) {
        ui.label(egui::RichText::new(marked).color(pal.text_weak));
    }
    if let Some(d) = &e.details {
        egui::CollapsingHeader::new("Details").id_salt("feature-error-details").show(ui, |ui| {
            ui.label(egui::RichText::new(d).monospace().size(11.0).color(pal.text_weak));
        });
    }
}

/// Why a file could not be opened, saved, imported or exported: the reason and what to
/// try, with the path and the system's words folded away under Details, as a feature's
/// failure is shown.
fn file_failure(ui: &mut egui::Ui, f: &FileFailure) {
    let pal = Palette::of(ui);
    // The window's title says what failed; the first line says why.
    ui.colored_label(pal.error, f.reason());
    ui.label(&f.suggestion);
    if let Some(d) = &f.details {
        egui::CollapsingHeader::new("Details").id_salt("file-failure-details").show(ui, |ui| {
            ui.label(egui::RichText::new(d).monospace().size(11.0).color(pal.text_weak));
        });
    }
}

/// Where a failure's geometry is marked, for the line under its message in the editor.
fn marked_in_view(e: &anvil_model::FeatureError) -> Option<String> {
    match e.points.len() {
        0 => {}
        1 => return Some("The open end of its sketch is marked in red in the view.".into()),
        n => return Some(format!("The {n} open ends of its sketch are marked in red in the view.")),
    }
    let what = match (e.edges.len(), e.faces.len()) {
        (0, 0) => return None,
        (1, 0) => "The edge".to_string(),
        (n, 0) => format!("The {n} edges"),
        (0, 1) => "The face".to_string(),
        (0, n) => format!("The {n} faces"),
        _ => "The edges and faces".to_string(),
    };
    let verb = if e.edges.len() + e.faces.len() == 1 { "is" } else { "are" };
    Some(format!("{what} it failed on {verb} marked in red in the view."))
}

/// End-to-end UI tests: real egui frames driven by synthetic mouse input (no window or GPU).
#[cfg(test)]
mod ui_tests {
    use super::*;
    use anvil_kernel::v2;
    use anvil_sketch::{Constraint, Geom, ORIGIN};
    use eframe::egui::{vec2, Event, PointerButton, Pos2, RawInput, Rect};

    struct Harness {
        ctx: egui::Context,
        app: AnvilApp,
        /// Modifier keys held during the next steps.
        mods: Modifiers,
    }

    impl Harness {
        fn new() -> Harness {
            let ctx = egui::Context::default();
            let app = AnvilApp::new(&ctx, None, None, None);
            let mut h = Harness { ctx, app, mods: Modifiers::NONE };
            h.step(vec![]);
            h.step(vec![]);
            h
        }

        fn step(&mut self, events: Vec<Event>) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                events,
                modifiers: self.mods,
                ..Default::default()
            };
            let app = &mut self.app;
            let _ = self.ctx.run(input, |ctx| app.frame(ctx));
        }

        fn button(&self, p: Pos2, pressed: bool) -> Event {
            Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: self.mods }
        }

        fn click(&mut self, p: Pos2) {
            self.step(vec![Event::PointerMoved(p)]);
            let (down, up) = (self.button(p, true), self.button(p, false));
            self.step(vec![down]);
            self.step(vec![up]);
            self.step(vec![]);
        }

        /// Clicks at a point of the open sketch.
        fn click_at(&mut self, x: f64, y: f64) {
            let p = self.screen(x, y);
            self.click(p);
        }

        /// Moves the pointer to a point of the open sketch.
        fn hover_at(&mut self, x: f64, y: f64) {
            let p = self.screen(x, y);
            self.step(vec![Event::PointerMoved(p)]);
        }

        fn session(&mut self) -> &mut SketchSession {
            self.app.sketch.as_mut().expect("sketch open")
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.step(vec![Event::PointerMoved(from)]);
            let down = self.button(from, true);
            self.step(vec![down]);
            for i in 1..=8 {
                let t = i as f32 / 8.0;
                self.step(vec![Event::PointerMoved(from + (to - from) * t)]);
            }
            let up = self.button(to, false);
            self.step(vec![up]);
            self.step(vec![]);
        }

        /// Screen position of a point in the open sketch.
        fn screen(&self, x: f64, y: f64) -> Pos2 {
            let s = self.app.sketch.as_ref().expect("sketch open");
            self.app.camera.project(s.frame.to_world(v2(x, y)), self.app.view_rect)
        }

        fn tool(&mut self, t: Tool) {
            self.app.sketch.as_mut().unwrap().set_tool(t);
            self.step(vec![]);
        }

        fn sketch(&self) -> &anvil_sketch::Sketch {
            let id = self.app.sketch.as_ref().unwrap().feature;
            &self.app.doc.sketch(id).unwrap().sketch
        }
    }

    fn line_ends(sk: &anvil_sketch::Sketch, e: usize) -> (anvil_kernel::Vec2, anvil_kernel::Vec2) {
        match sk.entities[e].geom {
            Geom::Line { a, b } => (sk.pos(a), sk.pos(b)),
            _ => panic!("not a line"),
        }
    }

    /// A 40 x 40 x 20 block from a sketch on the Front plane.
    fn block(h: &mut Harness) -> u32 {
        h.app.start_sketch(PlaneRef::Front);
        h.step(vec![]);
        let id = h.app.sketch.as_ref().unwrap().feature;
        h.app.doc.sketch_mut(id).unwrap().sketch.add_rectangle(v2(-20.0, -20.0), v2(20.0, 20.0));
        h.app.exit_sketch();
        h.app.cmd_extrude(BodyOp::Boss);
        h.step(vec![]);
        let ex = h.app.doc.features.last().unwrap().id;
        if let Some(FeatureKind::Extrude(e)) = h.app.doc.feature_mut(ex).map(|f| &mut f.kind) {
            e.depth = Dim::Value(20.0);
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        ex
    }

    #[test]
    fn snap_hook_on_a_clicked_face_points_out_and_undoes() {
        let mut h = Harness::new();
        let ex = block(&mut h);
        let full = 40.0 * 40.0 * 20.0;

        // Nothing selected: the command says what to pick and adds nothing.
        h.app.selection = Selection::None;
        let count = h.app.doc.features.len();
        h.app.cmd_snap_hook();
        assert!(h.app.message.as_ref().is_some_and(|(_, m)| m.contains("flat face the hook stands on")));
        assert_eq!(h.app.doc.features.len(), count);
        h.app.message = None;

        // Clicked near the top face's -X edge: a default hook there, pointing out over it.
        let top = FaceId { feature: ex, index: FaceId::END_CAP };
        h.app.selection = Selection::Face(top);
        h.app.face_click = Some((top, anvil_kernel::v3(-15.0, 2.0, 20.0)));
        h.app.cmd_snap_hook();
        h.step(vec![]);
        assert!(matches!(h.app.editor, Some(Editor::Feature { .. })), "the hook editor opens");
        let hook = h.app.doc.features.last().unwrap().id;
        let Some(FeatureKind::SnapHook(made)) = h.app.doc.feature(hook).map(|f| f.kind.clone()) else {
            panic!("the last feature is the hook");
        };
        assert_eq!(made.direction, Dim::Value(180.0));
        h.app.finish_editor(true);
        h.step(vec![]);
        let st = &h.app.state;
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let section = made.resolve(&Default::default()).unwrap();
        let v = st.body.mass_properties().volume;
        assert!((v - (full + section.volume())).abs() < 1e-6, "{v}");
        let b = st.body.bounds();
        assert!((b.max.z - (20.0 + section.top())).abs() < 1e-9);
        assert!((b.min.x + 20.0).abs() < 1e-9, "the hook's tip, at x = -16, stays on the block");
        assert_eq!(kind_name(&h.app.doc.feature(hook).unwrap().kind), "SnapHook");
        assert_eq!(h.app.doc.feature(hook).unwrap().name, "Snap-Hook1");

        // Undo takes the hook and its sketch away together.
        h.app.undo();
        h.step(vec![]);
        assert!(h.app.doc.feature(hook).is_none());
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - full).abs() / full < 1e-9, "{v}");
    }

    #[test]
    fn hooks_point_out_over_the_nearer_edge() {
        let m = v2(0.0, 0.0);
        assert_eq!(outward(m, m), 0.0);
        assert_eq!(outward(m, v2(15.0, -3.0)), 0.0);
        assert_eq!(outward(m, v2(-15.0, 3.0)), 180.0);
        assert_eq!(outward(m, v2(2.0, 12.0)), 90.0);
        assert_eq!(outward(m, v2(2.0, -12.0)), 270.0);
    }

    #[test]
    fn fastener_boss_on_a_selected_face_edits_and_undoes() {
        let mut h = Harness::new();
        let ex = block(&mut h);
        let full = 40.0 * 40.0 * 20.0;

        // Nothing selected: the command says what to pick and adds nothing.
        h.app.selection = Selection::None;
        let count = h.app.doc.features.len();
        h.app.cmd_fastener_boss();
        assert!(h.app.message.as_ref().is_some_and(|(_, m)| m.contains("flat face the boss stands on")));
        assert_eq!(h.app.doc.features.len(), count);
        h.app.message = None;

        // On the top face: an M3 heat-set insert boss at the face's middle.
        h.app.selection = Selection::Face(FaceId { feature: ex, index: FaceId::END_CAP });
        h.app.cmd_fastener_boss();
        h.step(vec![]);
        assert!(matches!(h.app.editor, Some(Editor::Feature { .. })), "the boss editor opens");
        let boss = h.app.doc.features.last().unwrap().id;
        // A straight boss, so the volume is a cylinder less the insert's hole.
        if let Some(FeatureKind::FastenerBoss(b)) = h.app.doc.feature_mut(boss).map(|f| &mut f.kind) {
            b.draft = Dim::Value(0.0);
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        let st = &h.app.state;
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let pi = std::f64::consts::PI;
        let added = pi * 3.6 * 3.6 * 10.0 - pi * 2.0 * 2.0 * 6.7;
        let v = st.body.mass_properties().volume;
        assert!((v - (full + added)).abs() / full < 1e-3, "{v}");
        assert!((st.body.bounds().max.z - 30.0).abs() < 1e-9);
        assert_eq!(kind_name(&h.app.doc.feature(boss).unwrap().kind), "FastenerBoss");
        assert_eq!(h.app.doc.feature(boss).unwrap().name, "Fastener-Boss1");

        // Undo takes the boss and its sketch away together.
        h.app.undo();
        h.step(vec![]);
        assert!(h.app.doc.feature(boss).is_none());
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - full).abs() / full < 1e-9, "{v}");
    }

    #[test]
    fn lip_and_groove_picks_its_rim_edits_and_undoes() {
        let mut h = Harness::new();
        let ex = block(&mut h);
        let rim = FaceId { feature: ex, index: FaceId::END_CAP };
        h.app
            .doc
            .add_feature(FeatureKind::Shell(ShellFeature { remove: vec![rim], thickness: Dim::Value(2.5) }));
        h.app.rebuild();
        h.step(vec![]);
        let shelled = h.app.state.body.mass_properties().volume;

        // With nothing selected the editor opens with no rim, and says so.
        h.app.selection = Selection::None;
        h.app.cmd_lip_groove();
        h.step(vec![]);
        assert!(matches!(h.app.editor, Some(Editor::Feature { .. })), "the editor opens");
        let id = h.app.doc.features.last().unwrap().id;
        assert!(h.app.state.errors.get(&id).is_some_and(|e| e.cause.contains("no rim face is picked")));
        assert_eq!(h.app.pick_target().map(|(i, _)| i), Some(id), "it picks faces");

        // Clicking the rim picks it; switching to a groove cuts it.
        h.app.toggle_pick(id, None, Some(rim));
        if let Some(FeatureKind::LipGroove(l)) = h.app.doc.feature_mut(id).map(|f| &mut f.kind) {
            assert_eq!(l.faces, vec![rim]);
            l.kind = LipOrGroove::Groove;
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        let st = &h.app.state;
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let removed = 2.2 * (37.8 * 37.8 - 35.0 * 35.0);
        let v = st.body.mass_properties().volume;
        assert!((shelled - v - removed).abs() < 1e-6 * shelled, "{} vs {removed}", shelled - v);
        let f = h.app.doc.feature(id).unwrap();
        assert_eq!(f.name, "Groove1", "a lip switched to a groove is named as one");
        assert_eq!(kind_name(&f.kind), "LipGroove");

        // Undo takes it away.
        h.app.undo();
        h.step(vec![]);
        assert!(h.app.doc.feature(id).is_none());
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - shelled).abs() < 1e-9 * shelled, "{v}");
    }

    #[test]
    fn hole_on_a_selected_face_then_more_points() {
        let mut h = Harness::new();
        let ex = block(&mut h);
        let full = 40.0 * 40.0 * 20.0;

        // Hole on the top face: one M6 clearance hole through, at the face's middle.
        h.app.selection = Selection::Face(FaceId { feature: ex, index: FaceId::END_CAP });
        h.app.cmd_hole();
        h.step(vec![]);
        assert!(matches!(h.app.editor, Some(Editor::Feature { .. })), "the hole editor opens");
        h.app.finish_editor(true);
        h.step(vec![]);
        let st = &h.app.state;
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let one = std::f64::consts::PI * 3.3 * 3.3 * 20.0;
        let v = st.body.mass_properties().volume;
        assert!((v - (full - one)).abs() / full < 1e-3, "{v}");
        let hole = h.app.doc.features.last().unwrap().id;
        let Some(FeatureKind::Hole(hf)) = h.app.doc.feature(hole).map(|f| f.kind.clone()) else {
            panic!("expected a hole")
        };
        let centre = h.app.state.frames[&hf.sketch]
            .to_world(hole::positions(&h.app.doc.sketch(hf.sketch).unwrap().sketch)[0]);
        assert!((centre - Vec3 { x: 0.0, y: 0.0, z: 20.0 }).length() < 1e-9, "{centre:?}");

        // Add a second point with the Point tool: the hole feature cuts two holes.
        h.app.edit_sketch(hf.sketch);
        h.step(vec![]);
        h.tool(Tool::Point);
        let p = h.screen(10.0, 10.0);
        h.click(p);
        h.app.exit_sketch();
        h.step(vec![]);
        assert_eq!(hole::positions(&h.app.doc.sketch(hf.sketch).unwrap().sketch).len(), 2);
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - (full - 2.0 * one)).abs() / full < 1e-3, "{v}");
    }

    /// Issue #62: the Text tool places text where it is clicked, hands over to Select
    /// with the text selected, the text drags by its anchor, and undo takes it away.
    #[test]
    fn text_tool_places_drags_and_undoes() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Text);
        h.session().params.text =
            anvil_sketch::text::SketchText::new("AB", anvil_sketch::text::OUTLINE_FONT, 10.0);
        h.click_at(5.0, 5.0);
        let (e, at) = {
            let sk = h.sketch();
            assert_eq!(sk.entities.len(), 1);
            let Geom::Text { at, text } = &sk.entities[0].geom else { panic!("not text") };
            assert_eq!(text.text, "AB");
            (0, *at)
        };
        assert!((h.sketch().pos(at) - v2(5.0, 5.0)).length() < 0.5, "{:?}", h.sketch().pos(at));
        assert_eq!(h.session().tool, Tool::Select);
        assert_eq!(h.session().selection, vec![SkSel::Entity(e)]);
        assert_eq!(h.sketch().profiles().expect("text profiles").len(), 2);

        // Drag from inside the letters: the anchor follows the pointer.
        let before = h.sketch().pos(at);
        let (from, to) =
            (h.screen(before.x + 3.0, before.y + 4.0), h.screen(before.x + 13.0, before.y + 4.0));
        h.drag(from, to);
        let after = h.sketch().pos(at);
        assert!((after - before - v2(10.0, 0.0)).length() < 0.5, "{before:?} -> {after:?}");

        h.app.undo();
        h.step(vec![]);
        assert!((h.sketch().pos(at) - before).length() < 1e-9, "undo takes the drag back");
        h.app.undo();
        h.step(vec![]);
        assert!(h.sketch().entities.is_empty(), "undo takes the text away");
    }

    #[test]
    fn hole_needs_a_face_or_points() {
        let mut h = Harness::new();
        block(&mut h);
        h.app.selection = Selection::None;
        let n = h.app.doc.features.len();
        h.app.cmd_hole();
        assert_eq!(h.app.doc.features.len(), n);
        assert!(h.app.message.as_ref().is_some_and(|(_, m)| m.contains("planar face")));
    }

    #[test]
    fn sketch_plate_with_hole_and_extrude() {
        let mut h = Harness::new();
        h.app.start_sketch(PlaneRef::Front);
        h.step(vec![]);
        assert!(h.app.view_rect.width() > 100.0);

        h.tool(Tool::Rectangle);
        let (a, b) = (h.screen(-20.0, -10.0), h.screen(20.0, 10.0));
        h.click(a);
        h.click(b);
        assert_eq!(h.sketch().entities.len(), 4, "rectangle creates four lines");

        // Circle centered by clicking on the origin, which snaps to it.
        h.tool(Tool::Circle);
        let (c, r) = (h.screen(0.0, 0.0), h.screen(5.0, 0.0));
        h.click(c);
        h.click(r);
        let sk = h.sketch();
        assert_eq!(sk.entities.len(), 5);
        match sk.entities[4].geom {
            Geom::Circle { c, r } => {
                assert_eq!(c, ORIGIN, "circle center snapped to the origin");
                assert!((r - 5.0).abs() < 0.3, "radius {r}");
            }
            _ => panic!("expected a circle"),
        }

        // Dimension tool on the bottom edge: pick the line, then click to place.
        h.tool(Tool::Dimension);
        let (mid, place) = (h.screen(0.0, -10.0), h.screen(0.0, -16.0));
        h.click(mid);
        h.click(place);
        assert!(h.sketch().constraints.iter().any(|c| matches!(c, Constraint::Length { line: 0, .. })));

        h.app.exit_sketch();
        h.step(vec![]);
        h.app.cmd_extrude(BodyOp::Boss);
        h.step(vec![]);
        h.app.finish_editor(true);
        h.step(vec![]);

        let st = &h.app.state;
        assert!(st.errors.is_empty(), "{:?}", st.errors);
        let w = 40.0;
        let v = st.body.mass_properties().volume;
        let expected = (w * 20.0 - std::f64::consts::PI * 25.0) * 10.0;
        assert!((v - expected).abs() / expected < 0.05, "volume {v} vs {expected}");
        assert_eq!(st.body.open_edges(), 0);

        // Undo takes the extrude back out.
        h.app.undo();
        h.step(vec![]);
        assert!(h.app.state.body.is_empty());
        h.app.redo();
        h.step(vec![]);
        assert!(!h.app.state.body.is_empty());
    }

    #[test]
    fn dimension_tool_infers_places_and_flags_over_defining() {
        let mut h = Harness::new();
        h.app.start_sketch(PlaneRef::Front);
        h.step(vec![]);
        h.tool(Tool::Rectangle);
        let (a, b) = (h.screen(-20.0, -10.0), h.screen(20.0, 10.0));
        h.click(a);
        h.click(b);
        h.tool(Tool::Circle);
        let (c, r) = (h.screen(0.0, 0.0), h.screen(5.0, 0.0));
        h.click(c);
        h.click(r);
        let radius = h.sketch().radius(4);

        h.tool(Tool::Dimension);
        // A circle, placed up and to the right: its diameter, with the value where it was
        // placed.
        let (rim, place) = (h.screen(radius, 0.0), h.screen(12.0, 8.0));
        h.click(rim);
        assert_eq!(h.app.sketch.as_ref().unwrap().picks.len(), 1);
        h.click(place);
        let ci = h.sketch().constraints.len() - 1;
        assert_eq!(h.sketch().constraints[ci], Constraint::Diameter { entity: 4, value: 2.0 * radius });
        let at = anvil_sketch::dimension::label_position(h.sketch(), ci).unwrap();
        assert!(at.distance(v2(12.0, 8.0)) < 0.2, "label at {at:?}");
        assert!(h.app.sketch.as_ref().unwrap().dim_edit.is_some(), "the value box opens");

        // The bottom edge: its length.
        let (mid, place) = (h.screen(0.0, -10.0), h.screen(0.0, -16.0));
        h.click(mid);
        h.click(place);
        let len = h.sketch().constraints.len() - 1;
        assert!(
            matches!(h.sketch().constraints[len], Constraint::Length { line: 0, value } if (value - 40.0).abs() < 1e-3)
        );

        // Esc takes back the last pick.
        h.click(h.screen(20.0, 0.0));
        assert_eq!(h.app.sketch.as_ref().unwrap().picks.len(), 1);
        h.step(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        h.step(vec![]);
        assert!(h.app.sketch.as_ref().unwrap().picks.is_empty());
        assert_eq!(h.app.sketch.as_ref().unwrap().tool, Tool::Dimension, "Esc with picks keeps the tool");

        // Two opposite corners, placed above: the horizontal distance, which the length
        // already sets, so it over-defines the sketch and is held as a reference.
        let n = h.sketch().constraints.len();
        h.click(h.screen(-20.0, -10.0));
        h.click(h.screen(20.0, 10.0));
        h.click(h.screen(0.0, 15.0));
        let sk = h.sketch();
        assert_eq!(sk.constraints.len(), n + 1);
        assert!(
            matches!(sk.constraints[n], Constraint::HDistance { value, .. } if (value.abs() - 40.0).abs() < 1e-3)
        );
        assert!(sk.is_reference(n));
        let s = h.app.sketch.as_ref().unwrap();
        assert_eq!(s.over_define, Some(n));
        assert!(s.status.converged, "a reference dimension does not over-define: {:?}", s.status);

        // Changing the driving length moves the reference dimension with it.
        let id = s.feature;
        let sf = h.app.doc.sketch_mut(id).unwrap();
        sf.sketch.constraints[len].set_value(50.0);
        sf.sketch.solve();
        assert!(
            matches!(sf.sketch.constraints[n], Constraint::HDistance { value, .. } if (value.abs() - 50.0).abs() < 1e-6)
        );

        // Keeping it driving instead makes it redundant, and a different value conflicts.
        let s = h.app.sketch.as_mut().unwrap();
        s.resolve_over_define(h.app.doc.sketch_mut(id).unwrap(), OverDefine::Driving);
        assert!(!h.sketch().is_reference(n));
        assert!(anvil_sketch::dimension::over_defines(h.sketch(), n));
        let sf = h.app.doc.sketch_mut(id).unwrap();
        sf.sketch.constraints[n].set_value(45.0);
        assert!(!sf.sketch.solve().converged);
        sf.sketch.constraints[n].set_value(50.0);
        h.app.sketch.as_mut().unwrap().status = h.app.doc.sketch_mut(id).unwrap().sketch.solve();

        // Dragging a value in the select tool moves its label.
        h.tool(Tool::Select);
        let from = anvil_sketch::dimension::label_position(h.sketch(), ci).unwrap();
        let (f, t) = (h.screen(from.x, from.y), h.screen(-14.0, 12.0));
        h.drag(f, t);
        let at = anvil_sketch::dimension::label_position(h.sketch(), ci).unwrap();
        assert!(at.distance(v2(-14.0, 12.0)) < 0.2, "label dragged to {at:?}");
    }

    #[test]
    fn dragging_a_corner_keeps_the_rectangle() {
        let mut h = Harness::new();
        h.app.start_sketch(PlaneRef::Top);
        h.step(vec![]);
        h.tool(Tool::Rectangle);
        let (a, b) = (h.screen(0.0, 0.0), h.screen(20.0, 10.0));
        h.click(a);
        h.click(b);
        h.tool(Tool::Select);
        let (from, to) = (h.screen(20.0, 10.0), h.screen(30.0, 18.0));
        h.drag(from, to);

        let sk = h.sketch();
        for e in 0..4 {
            let (p, q) = line_ends(sk, e);
            let d = q - p;
            assert!(d.x.abs() < 1e-6 || d.y.abs() < 1e-6, "line {e} is no longer axis aligned: {d:?}");
        }
        let far = sk.points.iter().map(|p| p.x + p.y).fold(f64::MIN, f64::max);
        assert!((far - 48.0).abs() < 1.0, "corner did not follow the drag: {far}");
    }

    #[test]
    fn click_face_then_sketch_on_it() {
        let mut h = Harness::new();
        h.app.load_document(crate::sample::sample_part(), None);
        for _ in 0..3 {
            h.step(vec![]);
        }
        // A point on the plate's top face, clear of the holes and the boss.
        let p = h.app.camera.project(anvil_kernel::v3(35.0, 10.0, 0.0), h.app.view_rect);
        h.click(p);
        let Selection::Face(face) = h.app.selection else {
            panic!("expected a face selection, got {:?}", h.app.selection)
        };
        assert_eq!(face.index, FaceId::END_CAP, "top cap of the base extrude");
        h.app.cmd_sketch();
        h.step(vec![]);
        let s = h.app.sketch.as_ref().expect("sketch started on the face");
        assert!((s.frame.origin.y - 10.0).abs() < 1e-9);
        assert!((s.frame.z - anvil_kernel::Vec3::Y).length() < 1e-9);
    }

    /// A 40 x 20 x 10 block (sketch on Top, extruded 10 up).
    fn block_doc() -> (Document, u32) {
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Top);
        sf.sketch.add_rectangle(v2(-20.0, -10.0), v2(20.0, 10.0));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        let ex = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            end: EndCondition::Blind,
            depth: Dim::Value(10.0),
            reverse: false,
            op: BodyOp::Boss,
            ..Default::default()
        }));
        (doc, ex)
    }

    #[test]
    fn fillet_by_clicking_edges() {
        let mut h = Harness::new();
        let (doc, ex) = block_doc();
        h.app.load_document(doc, None);
        for _ in 0..3 {
            h.step(vec![]);
        }
        h.app.cmd_edge_treatment(false);
        h.step(vec![]);
        // Pick a top edge: between the end cap and a side face of the extrude. Take the
        // one whose midpoint lies farthest on screen from every other edge, so the
        // click cannot land on an edge behind it (the edge list's order is not fixed).
        let body = h.app.pick_body.as_ref().unwrap();
        let (cam, rect) = (h.app.camera, h.app.view_rect);
        let screen_gap = |p: Pos2, a: Pos2, b: Pos2| {
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_sq().max(1e-12)).clamp(0.0, 1.0);
            (a + ab * t - p).length()
        };
        let clearance = |e: &anvil_kernel::solid::ModelEdge| {
            let mid = cam.project((e.seg[0] + e.seg[1]) * 0.5, rect);
            body.edges
                .iter()
                .filter(|o| o.faces != e.faces)
                .map(|o| screen_gap(mid, cam.project(o.seg[0], rect), cam.project(o.seg[1], rect)))
                .fold(f32::INFINITY, f32::min)
        };
        let target = body
            .edges
            .iter()
            .filter(|e| {
                let f = e.faces;
                f.a.feature == ex
                    && f.b.feature == ex
                    && (f.a.index == FaceId::END_CAP || f.b.index == FaceId::END_CAP)
            })
            .max_by(|a, b| clearance(a).total_cmp(&clearance(b)))
            .copied()
            .expect("a top edge");
        let mid = (target.seg[0] + target.seg[1]) * 0.5;
        let p = h.app.camera.project(mid, h.app.view_rect);
        h.click(p);
        let id = match &h.app.editor {
            Some(Editor::Feature { id, .. }) => *id,
            _ => panic!("fillet editor not open"),
        };
        let edges = |h: &Harness| match &h.app.doc.feature(id).unwrap().kind {
            FeatureKind::Fillet(f) => f.edges.clone(),
            _ => unreachable!(),
        };
        assert_eq!(edges(&h), vec![target.faces], "clicking the edge selects it");
        // Clicking again deselects, a third click selects it again.
        h.click(p);
        assert!(edges(&h).is_empty());
        h.click(p);
        assert_eq!(edges(&h).len(), 1);

        let before = h.app.pick_body.as_ref().unwrap().solid.mass_properties().volume;
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        assert!(h.app.pick_body.is_none());
        let len = (target.seg[0] - target.seg[1]).length();
        let removed = before - h.app.state.body.mass_properties().volume;
        // Corner area (1 - pi/4) r^2 with r = 2, along the whole edge. The rounding arc is
        // faceted in 10-degree chords, which over-cuts this small region by about 2%.
        let expected = (1.0 - std::f64::consts::PI / 4.0) * 4.0 * len;
        assert!((removed - expected).abs() / expected < 0.03, "removed {removed}, expected {expected}");
    }

    /// Issue #91: a Base Flange on a sketch gives the part its sheet-metal parameters; a
    /// Flange goes on the edge clicked; OK keeps it, and undo takes each back in turn.
    #[test]
    fn base_flange_then_flange_by_clicking_an_edge_and_undo() {
        let mut h = Harness::new();
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Top);
        sf.sketch.add_rectangle(v2(-30.0, -20.0), v2(30.0, 20.0));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        h.app.load_document(doc, None);
        h.step(vec![]);
        h.app.selection = Selection::Feature(sk);
        h.app.cmd_base_flange();
        let bf = match &h.app.editor {
            Some(Editor::Feature { id, .. }) => *id,
            _ => panic!("base flange editor not open"),
        };
        assert_eq!(h.app.doc.sheet_metal, Some(SheetMetal::default()));
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        let plate = h.app.state.body.mass_properties().volume;
        assert!((plate - 60.0 * 40.0 * 2.0).abs() < 1e-6, "{plate}");

        h.app.cmd_sheet_edge(false);
        h.step(vec![]);
        let fl = match &h.app.editor {
            Some(Editor::Feature { id, .. }) => *id,
            _ => panic!("flange editor not open"),
        };
        // Click a top edge of the plate, the one nearest the viewer.
        let body = h.app.pick_body.as_ref().unwrap();
        let (cam, rect) = (h.app.camera, h.app.view_rect);
        let target = body
            .edges
            .iter()
            .filter(|e| {
                let f = e.faces;
                f.a.feature == bf
                    && f.b.feature == bf
                    && (f.a.index == FaceId::END_CAP || f.b.index == FaceId::END_CAP)
            })
            .max_by(|a, b| {
                let y = |e: &anvil_kernel::solid::ModelEdge| cam.project((e.seg[0] + e.seg[1]) * 0.5, rect).y;
                y(a).total_cmp(&y(b))
            })
            .copied()
            .expect("a top edge");
        let p = cam.project((target.seg[0] + target.seg[1]) * 0.5, rect);
        h.click(p);
        match &h.app.doc.feature(fl).unwrap().kind {
            FeatureKind::Flange(f) => assert_eq!(f.edge, Some(target.faces)),
            _ => unreachable!(),
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        let len = (target.seg[0] - target.seg[1]).length();
        // Outside face on the edge, 90 degrees, 20 long, R = T = 2: trims R + T, adds a
        // quarter annulus and a 16 mm run.
        let added = len * (std::f64::consts::PI / 4.0 * 12.0 + 2.0 * 16.0 - 2.0 * 4.0);
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - plate - added).abs() / added < 0.02, "{v} vs {}", plate + added);

        h.app.undo();
        assert!(h.app.doc.feature(fl).is_none());
        h.app.undo();
        assert!(h.app.doc.feature(bf).is_none());
        assert_eq!(h.app.doc.sheet_metal, None);
        h.app.redo();
        h.app.redo();
        assert!(h.app.doc.feature(fl).is_some());
    }

    /// A fillet too large for some of its edges marks those edges while it is edited,
    /// and says so under its message. The block is 40 x 20 x 10: its 10 mm sides leave a
    /// 15 mm round no room on the top edges.
    #[test]
    fn a_failed_fillet_marks_the_edges_it_failed_on() {
        let mut h = Harness::new();
        let (mut doc, ex) = block_doc();
        let top = FaceId { feature: ex, index: FaceId::END_CAP };
        let (a, b) = (EdgeRef::new(top, FaceId::side(ex, 0)), EdgeRef::new(top, FaceId::side(ex, 1)));
        let id = doc.add_feature(FeatureKind::Fillet(FilletFeature {
            edges: vec![a, b],
            radius: Dim::Value(15.0),
            profile: FilletProfile::Circular,
            tangent_propagation: false,
            variable: None,
        }));
        h.app.load_document(doc, None);
        h.step(vec![]);
        // Not marked until the fillet is being edited.
        assert!(h.app.editing_failure().is_none());
        let before = h.app.doc.clone();
        h.app.open_editor(id, before, false);
        h.step(vec![]);
        let e = h.app.editing_failure().cloned().expect("the fillet failed");
        assert_eq!(e.edges, vec![a, b]);
        assert_eq!(
            marked_in_view(&e).as_deref(),
            Some("The 2 edges it failed on are marked in red in the view.")
        );
        // Both edges are on the body the editor shows, so both are drawn.
        let shown = &h.app.pick_body.as_ref().expect("picking edges").edges;
        assert!([a, b].iter().all(|e| shown.iter().any(|m| m.faces == *e)));
    }

    /// An extrude of an open sketch marks the sketch's two loose ends while it is edited
    /// or selected, and while its sketch is open for editing, and not otherwise (#199).
    #[test]
    fn a_failed_extrude_marks_its_sketchs_open_ends() {
        use anvil_model::failure::SketchPoint;
        let mut h = Harness::new();
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Top);
        let a = sf.sketch.add_point(v2(5.0, 10.0));
        let corner = sf.sketch.add_point(v2(5.0, 0.0));
        let b = sf.sketch.add_point(v2(25.0, 0.0));
        sf.sketch.add_line(a, corner);
        sf.sketch.add_line(corner, b);
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        let id = doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            end: EndCondition::Blind,
            depth: Dim::Value(10.0),
            op: BodyOp::Boss,
            ..Default::default()
        }));
        h.app.load_document(doc, None);
        h.step(vec![]);
        let want = vec![SketchPoint { sketch: sk, point: a }, SketchPoint { sketch: sk, point: b }];
        assert!(h.app.failed_points().is_empty());
        h.app.selection = Selection::Feature(id);
        assert_eq!(h.app.failed_points(), want);
        h.app.selection = Selection::None;
        let before = h.app.doc.clone();
        h.app.open_editor(id, before, false);
        h.step(vec![]);
        assert_eq!(h.app.failed_points(), want);
        let e = h.app.state.errors.get(&id).cloned().expect("the extrude failed");
        assert_eq!(
            marked_in_view(&e).as_deref(),
            Some("The 2 open ends of its sketch are marked in red in the view.")
        );
        h.app.editor = None;
        h.app.edit_sketch(sk);
        h.step(vec![]);
        assert_eq!(h.app.failed_points(), want);
    }

    /// Opening a part that is not there, importing a file that is not STEP and saving
    /// into a folder that is not there each say what failed, why and what to do, with
    /// the path under Details, and leave the open part as it was (#199).
    #[test]
    fn file_errors_say_what_failed_and_what_to_do() {
        let mut h = Harness::new();
        let dir = std::env::temp_dir().join(format!("anvil-file-errors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let missing = dir.join("bracket.anvprt");
        h.app.open_path(&missing);
        h.step(vec![]);
        let f = h.app.file_failure.take().expect("open failed");
        assert_eq!(f.title(), "Could not open bracket.anvprt");
        assert_eq!(f.cause, "the file does not exist; it may have been moved, renamed or deleted");
        assert!(f.details.as_deref().is_some_and(|d| d.starts_with(&missing.display().to_string())));
        assert!(h.app.message.is_none());

        let text = dir.join("notes.step");
        std::fs::write(&text, "these are not STEP data").expect("write");
        h.app.open_path(&text);
        let f = h.app.file_failure.take().expect("import failed");
        assert_eq!(f.title(), "Could not import notes.step");
        assert_eq!(f.cause, "it is not a STEP file");

        let damaged = dir.join("damaged.anvprt");
        std::fs::write(&damaged, "{\"format\": ").expect("write");
        h.app.open_path(&damaged);
        let f = h.app.file_failure.take().expect("open failed");
        assert_eq!(f.cause, "the file is damaged, or is not an AnvilCAD part file");

        // Saving into a folder that is not there: the part stays unsaved.
        let (doc, _) = block_doc();
        h.app.load_document(doc, None);
        h.app.path = Some(dir.join("gone").join("block.anvprt"));
        h.app.save(false);
        h.step(vec![]);
        let f = h.app.file_failure.clone().expect("save failed");
        assert_eq!(f.title(), "Could not save block.anvprt");
        assert_eq!(f.cause, "the folder it goes in does not exist");
        assert!(h.app.is_dirty() || h.app.saved != h.app.doc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marked_in_view_counts_edges_and_faces() {
        let e = |edges: usize, faces: usize| anvil_model::FeatureError {
            feature: "Shell1".into(),
            cause: "c".into(),
            suggestion: "s.".into(),
            details: None,
            edges: vec![
                EdgeRef::new(FaceId { feature: 1, index: 0 }, FaceId { feature: 1, index: 1 });
                edges
            ],
            faces: vec![FaceId { feature: 1, index: 0 }; faces],
            points: Vec::new(),
        };
        assert_eq!(marked_in_view(&e(0, 0)), None);
        assert_eq!(
            marked_in_view(&e(1, 0)).as_deref(),
            Some("The edge it failed on is marked in red in the view.")
        );
        assert_eq!(
            marked_in_view(&e(0, 1)).as_deref(),
            Some("The face it failed on is marked in red in the view.")
        );
        assert_eq!(
            marked_in_view(&e(0, 3)).as_deref(),
            Some("The 3 faces it failed on are marked in red in the view.")
        );
    }

    #[test]
    fn shell_from_selected_face() {
        let mut h = Harness::new();
        let (doc, ex) = block_doc();
        h.app.load_document(doc, None);
        for _ in 0..3 {
            h.step(vec![]);
        }
        // Select the top face, then Shell: it becomes the open face.
        h.app.selection = Selection::Face(FaceId { feature: ex, index: FaceId::END_CAP });
        h.app.cmd_shell();
        h.step(vec![]);
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        let v = h.app.state.body.mass_properties().volume;
        let expected = 40.0 * 20.0 * 10.0 - 38.0 * 18.0 * 9.0;
        assert!((v - expected).abs() < 1e-4, "{v} vs {expected}");
    }

    #[test]
    fn split_a_block_into_bodies_and_scale_one() {
        let mut h = Harness::new();
        block(&mut h);
        // Split along the Right plane (x = 0): two 20 x 40 x 20 halves.
        h.app.selection = Selection::Plane(PlaneRef::Right);
        h.app.cmd_body(3);
        h.step(vec![]);
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        assert_eq!(h.app.state.body_names.len(), 2);
        let first = h.app.state.body_names[0];
        // Scale the first half by 2 about its centroid: 16000 becomes 128000.
        h.app.cmd_body(4);
        h.step(vec![]);
        let id = h.app.doc.features.last().unwrap().id;
        if let Some(FeatureKind::Scale(x)) = h.app.doc.feature_mut(id).map(|f| &mut f.kind) {
            x.bodies = vec![first];
            x.factors = [Dim::Value(2.0), Dim::Value(2.0), Dim::Value(2.0)];
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - (128000.0 + 16000.0)).abs() < 1e-6, "{v}");
    }

    #[test]
    fn mirror_body_and_measure() {
        let mut h = Harness::new();
        let ex = block(&mut h);
        // Mirror with nothing selected mirrors the body; in its own right face it doubles.
        h.app.selection = Selection::None;
        h.app.cmd_mirror();
        h.step(vec![]);
        let m = h.app.doc.features.last().unwrap().id;
        if let Some(FeatureKind::Mirror(x)) = h.app.doc.feature_mut(m).map(|f| &mut f.kind) {
            x.plane = PlaneRef::Face(FaceId::side(ex, 1));
        }
        h.app.finish_editor(true);
        h.step(vec![]);
        assert!(h.app.state.errors.is_empty(), "{:?}", h.app.state.errors);
        let v = h.app.state.body.mass_properties().volume;
        assert!((v - 2.0 * 32000.0).abs() < 1e-6, "{v}");
        // Measure the top face: 80 x 40.
        h.app.measure = Some(vec![measure::Pick::Face(FaceId { feature: ex, index: FaceId::END_CAP })]);
        h.step(vec![]);
        let m = measure::measure(&h.app.state, h.app.measure.as_ref().unwrap(), &Default::default()).unwrap();
        assert!((m.area.unwrap() - 3200.0).abs() < 1e-6, "{:?}", m.area);
    }

    #[test]
    fn line_chain_closes_into_profile() {
        let mut h = Harness::new();
        h.app.start_sketch(PlaneRef::Right);
        h.step(vec![]);
        h.tool(Tool::Line);
        let pts = [(0.0, 0.0), (30.0, 0.0), (30.0, 12.0), (10.0, 25.0), (0.0, 0.0)];
        for (x, y) in pts {
            let p = h.screen(x, y);
            h.click(p);
        }
        let sk = h.sketch();
        assert_eq!(sk.entities.len(), 4);
        // Nearly horizontal first segment got an automatic horizontal relation.
        assert!(sk.constraints.iter().any(|c| matches!(c, Constraint::Horizontal { line: 0 })));
        let profiles = sk.profiles().expect("closed profile");
        assert_eq!(profiles.len(), 1);
    }

    fn new_sketch(h: &mut Harness) {
        h.app.start_sketch(PlaneRef::Front);
        h.step(vec![]);
    }

    fn profile_area(h: &Harness) -> f64 {
        let p = h.sketch().profiles().expect("closed profile");
        assert_eq!(p.len(), 1);
        p[0].area()
    }

    #[test]
    fn straight_slot_by_three_clicks() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::StraightSlot);
        h.click_at(-15.0, 10.0);
        h.click_at(15.0, 10.0);
        assert_eq!(h.sketch().entities.len(), 0, "the width pick is still to come");
        h.click_at(0.0, 15.0);
        let sk = h.sketch();
        assert_eq!(sk.entities.iter().filter(|e| !e.construction).count(), 4);
        assert_eq!(sk.entities.iter().filter(|e| e.construction).count(), 1);
        let a = profile_area(&h);
        assert!((a - (30.0 * 10.0 + std::f64::consts::PI * 25.0)).abs() < 0.05, "area {a}");
        let st = &h.app.sketch.as_ref().unwrap().status;
        assert!(st.converged && st.dof == 5, "a free slot has 5 freedoms: {st:?}");
    }

    #[test]
    fn polygon_by_two_clicks_centred_on_the_origin() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Polygon);
        h.session().params.polygon_circle = anvil_sketch::entities::PolygonCircle::Circumscribed;
        h.click_at(0.0, 0.0);
        h.click_at(10.0, 0.0);
        let sk = h.sketch();
        let sides: Vec<usize> = (0..sk.entities.len()).filter(|&e| sk.entities[e].is_line()).collect();
        assert_eq!(sides.len(), 6);
        for &l in &sides {
            assert!((sk.line_length(l) - 10.0).abs() < 1e-3, "{}", sk.line_length(l));
        }
        // The centre snapped to the origin, so only the size and turn are free.
        let st = &h.app.sketch.as_ref().unwrap().status;
        assert!(st.converged && st.dof == 2, "{st:?}");
        assert!((profile_area(&h) - 259.808).abs() < 0.05);
    }

    /// sketch-entities.md, "Ellipses", statement 28: centre, first axis end, then a click
    /// setting the second radius.
    #[test]
    fn ellipse_by_three_clicks() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Ellipse);
        h.click_at(10.0, 10.0);
        h.click_at(40.0, 10.0);
        h.hover_at(25.0, 30.0);
        h.click_at(25.0, 30.0);
        let sk = h.sketch();
        let e = sk.entities.iter().position(|e| e.is_ellipse()).expect("an ellipse");
        let (el, _, _) = anvil_sketch::ellipse::of(sk, e).expect("ellipse geometry");
        assert!((el.r1 - 30.0).abs() < 1e-3 && (el.r2 - 20.0).abs() < 1e-3, "{el:?}");
        assert!((profile_area(&h) - 600.0 * std::f64::consts::PI).abs() < 0.2, "{}", profile_area(&h));
        let st = &h.app.sketch.as_ref().unwrap().status;
        assert!(st.converged && st.dof == 5, "a free ellipse has 5 freedoms: {st:?}");
    }

    /// sketch-entities.md, "Splines", "Picks": each click adds a control point, a click
    /// on the last one finishes, and a line closes the arch into a profile of 3/5 of its
    /// box.
    #[test]
    fn control_spline_by_clicks() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::ControlSpline);
        for (x, y) in [(0.0, 0.0), (0.0, 30.0), (40.0, 30.0), (40.0, 0.0), (40.0, 0.0)] {
            h.click_at(x, y);
        }
        h.tool(Tool::Line);
        h.click_at(40.0, 0.0);
        h.click_at(0.0, 0.0);
        let sk = h.sketch();
        let e = sk.entities.iter().position(|e| e.is_spline()).expect("a spline");
        let Geom::ControlSpline { pts } = &sk.entities[e].geom else { panic!("not a control spline") };
        assert_eq!(pts.len(), 4);
        // The spline's first vertex snapped to the origin and the line shares both ends.
        assert_eq!(pts[0], ORIGIN);
        assert_eq!(sk.entities.len(), 2);
        assert!((profile_area(&h) - 720.0).abs() < 0.05, "{}", profile_area(&h));
    }

    /// A spline through points finishes on Enter; Escape abandons one.
    #[test]
    fn spline_finishes_on_enter_and_escape_abandons() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Spline);
        for (x, y) in [(0.0, 0.0), (15.0, 12.0), (30.0, 0.0)] {
            h.click_at(x, y);
        }
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        h.step(vec![key(egui::Key::Enter)]);
        let sk = h.sketch();
        let e = sk.entities.iter().position(|e| e.is_spline()).expect("a spline");
        let Geom::Spline { pts, .. } = &sk.entities[e].geom else { panic!("not a spline") };
        assert_eq!(pts.len(), 3);
        let st = &h.app.sketch.as_ref().unwrap().status;
        assert!(st.converged && st.dof == 4, "two free points past the origin: {st:?}");

        h.click_at(0.0, 20.0);
        h.click_at(10.0, 30.0);
        h.step(vec![key(egui::Key::Escape)]);
        h.step(vec![key(egui::Key::Enter)]);
        assert_eq!(h.sketch().entities.len(), 1, "the second spline was abandoned");

        // A control point spline with too few points waits for more.
        h.tool(Tool::ControlSpline);
        h.click_at(0.0, -10.0);
        h.click_at(10.0, -20.0);
        h.click_at(10.0, -20.0);
        assert_eq!(h.sketch().entities.len(), 1);
        assert_eq!(h.session().pick_count(), 2);
        assert!(h.session().notice.as_deref().unwrap_or("").contains("four"), "{:?}", h.session().notice);
    }

    /// A line and a spline sharing an end offer Tangent; adding it gives a spline through
    /// points a handle there, which the relation turns.
    #[test]
    fn spline_tangent_relation_from_the_panel() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Line);
        h.click_at(-30.0, 0.0);
        h.click_at(0.0, 0.0);
        h.tool(Tool::Spline);
        for (x, y) in [(0.0, 0.0), (20.0, 15.0), (40.0, 5.0), (40.0, 5.0)] {
            h.click_at(x, y);
        }
        let sk = h.sketch().clone();
        let line = sk.entities.iter().position(|e| e.is_line()).expect("line");
        let spline = sk.entities.iter().position(|e| e.is_spline()).expect("spline");
        let s = h.session();
        s.selection = vec![SkSel::Entity(line), SkSel::Entity(spline)];
        let rels = s.available_relations(&sk);
        let (_, group) = rels.into_iter().find(|(n, _)| *n == "Tangent").expect("Tangent is offered");
        let id = h.app.sketch.as_ref().unwrap().feature;
        let sf = h.app.doc.sketch_mut(id).unwrap();
        for c in group {
            sf.sketch.add_relation(c);
        }
        let r = sf.sketch.solve();
        assert!(r.converged, "{r:?}");
        let Geom::Spline { handles, .. } = &sf.sketch.entities[spline].geom else { panic!("not a spline") };
        assert!(handles[0].is_some());
        let sp = anvil_sketch::spline::of(&sf.sketch, spline).expect("curve");
        let (a, b) = line_ends(&sf.sketch, line);
        assert!((b - a).normalized().cross(sp.end_tangent(false)).abs() < 1e-8);
    }

    /// The partial ellipse runs the way the pointer went round the centre after the third
    /// click.
    #[test]
    fn partial_ellipse_follows_the_pointer() {
        for (ccw, via) in [(true, [(10.0, 40.0), (-15.0, 30.0)]), (false, [(10.0, -20.0), (-15.0, -10.0)])] {
            let mut h = Harness::new();
            new_sketch(&mut h);
            h.tool(Tool::PartialEllipse);
            h.click_at(10.0, 10.0);
            h.click_at(40.0, 10.0);
            h.click_at(40.0, 30.0);
            for (x, y) in via {
                h.hover_at(x, y);
            }
            h.hover_at(-20.0, 10.0);
            h.click_at(-20.0, 10.0);
            let sk = h.sketch();
            let e = sk.entities.iter().position(|e| e.is_ellipse()).expect("a partial ellipse");
            let Geom::EllipseArc { a, b, .. } = sk.entities[e].geom else { panic!("not partial") };
            let (el, t0, sweep) = anvil_sketch::ellipse::of(sk, e).expect("geometry");
            let mid = el.at(t0 + 0.5 * sweep);
            assert_eq!(mid.y > 10.0, ccw, "{mid:?}");
            let end = if ccw { sk.pos(b) } else { sk.pos(a) };
            assert!(end.distance(v2(-20.0, 10.0)) < 1e-3, "{end:?}");
            assert!(h.app.sketch.as_ref().unwrap().status.converged);
        }
    }

    #[test]
    fn sketch_fillets_by_clicking_corners() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Rectangle);
        h.click_at(10.0, 10.0);
        h.click_at(50.0, 30.0);
        h.tool(Tool::Fillet);
        h.session().params.fillet.radius = 5.0;
        h.click_at(10.0, 10.0);
        h.click_at(50.0, 30.0);
        let sk = h.sketch();
        let arcs: Vec<usize> = (0..sk.entities.len()).filter(|&e| !sk.entities[e].is_line()).collect();
        assert_eq!(arcs.len(), 2);
        assert!(sk.constraints.contains(&Constraint::Radius { entity: arcs[0], value: 5.0 }));
        assert!(
            sk.constraints.contains(&Constraint::Equal { a: arcs[0], b: arcs[1] }),
            "later fillets follow the first"
        );
        let removed = 25.0 - 25.0 * std::f64::consts::PI / 4.0;
        assert!((profile_area(&h) - (800.0 - 2.0 * removed)).abs() < 0.05, "{}", profile_area(&h));
        assert!(h.app.sketch.as_ref().unwrap().status.converged);
    }

    #[test]
    fn power_trim_by_click() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Line);
        h.click_at(-10.0, 5.0);
        h.click_at(10.0, 5.0);
        h.tool(Tool::Line);
        h.click_at(0.0, -5.0);
        h.click_at(0.0, 15.0);
        h.tool(Tool::Trim);
        h.click_at(5.0, 5.0);
        let sk = h.sketch();
        let (a, b) = line_ends(sk, 0);
        assert!(a.distance(v2(-10.0, 5.0)) < 1e-3 && b.distance(v2(0.0, 5.0)) < 1e-3, "{a:?} {b:?}");
        assert!(sk.constraints.iter().any(|c| matches!(c, Constraint::PointOnLine { line: 1, .. })));
    }

    #[test]
    fn tangent_arc_follows_the_pointer() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Line);
        h.click_at(10.0, 10.0);
        h.click_at(20.0, 10.0);
        h.tool(Tool::TangentArc);
        h.click_at(20.0, 10.0);
        // Leave forwards along the line, then come round to the end.
        h.hover_at(25.0, 10.5);
        h.click_at(20.0, 20.0);
        let sk = h.sketch();
        let arc = sk.entities.len() - 1;
        let Geom::Arc { c, .. } = sk.entities[arc].geom else { panic!("expected an arc") };
        assert!(sk.pos(c).distance(v2(20.0, 15.0)) < 1e-3, "{:?}", sk.pos(c));
        assert!((sk.radius(arc) - 5.0).abs() < 1e-3);
        assert!(sk.constraints.contains(&Constraint::Tangent { line: 0, entity: arc }));
    }

    #[test]
    fn centerpoint_arc_runs_the_way_the_pointer_went() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Arc);
        h.click_at(10.0, 10.0);
        h.click_at(20.0, 10.0);
        // Clockwise, three quarters of the way round.
        for (x, y) in [(17.0, 3.0), (10.0, 0.0), (3.0, 3.0), (0.0, 10.0)] {
            h.hover_at(x, y);
        }
        h.click_at(10.0, 20.0);
        let sk = h.sketch();
        let len = sk.measure(&Constraint::ArcLength { entity: 0, value: 0.0 }).unwrap();
        assert!((len - 10.0 * 1.5 * std::f64::consts::PI).abs() < 1e-2, "{len}");
    }

    #[test]
    fn automatic_relations_from_the_pointer() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        // s26: 1.7 degrees off horizontal gets Horizontal, 5.7 degrees does not.
        h.tool(Tool::Line);
        h.click_at(0.0, 0.0);
        h.click_at(10.0, 0.3);
        h.tool(Tool::Line);
        h.click_at(0.0, 20.0);
        h.click_at(10.0, 21.0);
        // With Ctrl held, a nearly horizontal line gets nothing.
        h.tool(Tool::Line);
        h.mods = Modifiers::CTRL;
        h.click_at(0.0, 40.0);
        h.click_at(10.0, 40.3);
        h.mods = Modifiers::NONE;
        let sk = h.sketch();
        let horiz: Vec<usize> = sk
            .constraints
            .iter()
            .filter_map(|c| match c {
                Constraint::Horizontal { line } => Some(*line),
                _ => None,
            })
            .collect();
        assert_eq!(horiz, vec![0]);

        // s27: a point on a line's midpoint marker stays at the midpoint.
        h.tool(Tool::Point);
        h.click_at(5.0, 20.5);
        let sk = h.sketch();
        let p = sk.points.len() - 1;
        assert!(sk.constraints.contains(&Constraint::Midpoint { p, line: 1 }), "{:?}", sk.constraints);
        let Geom::Line { b: end, .. } = sk.entities[1].geom else { panic!("a line") };
        let id = h.app.sketch.as_ref().unwrap().feature;
        let sf = h.app.doc.sketch_mut(id).unwrap();
        assert!(sf.sketch.drag_point(end, v2(30.0, 25.0)).converged);
        let (a, b) = line_ends(&sf.sketch, 1);
        assert!(sf.sketch.pos(p).distance((a + b) * 0.5) < 1e-7);
    }

    #[test]
    fn offset_a_rectangle_from_the_panel() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Rectangle);
        h.click_at(10.0, 10.0);
        h.click_at(50.0, 30.0);
        h.tool(Tool::Offset);
        h.click_at(30.0, 10.0);
        assert_eq!(h.session().selected_entities(), vec![0]);
        let id = h.app.sketch.as_ref().unwrap().feature;
        let s = h.app.sketch.as_mut().unwrap();
        s.params.offset.distance = 5.0;
        s.apply(h.app.doc.sketch_mut(id).unwrap()).unwrap();
        h.step(vec![]);
        let sk = h.sketch();
        assert_eq!(sk.entities.len(), 8);
        let xs: Vec<f64> = sk.points.iter().skip(1).map(|p| p.x).collect();
        let lo = xs.iter().copied().fold(f64::MAX, f64::min);
        let hi = xs.iter().copied().fold(f64::MIN, f64::max);
        assert!((lo - 5.0).abs() < 1e-3 && (hi - 55.0).abs() < 1e-3, "{lo} {hi}");
        assert!(sk.constraints.iter().any(|c| matches!(c, Constraint::Offset { .. })));
    }

    #[test]
    fn deleting_a_split_point_joins_the_line() {
        let mut h = Harness::new();
        new_sketch(&mut h);
        h.tool(Tool::Line);
        h.click_at(10.0, 10.0);
        h.click_at(50.0, 10.0);
        h.tool(Tool::Split);
        h.click_at(20.0, 10.0);
        assert_eq!(h.sketch().entities.len(), 2);
        let p = h.sketch().pick_point(v2(20.0, 10.0), 0.5).expect("split point");
        h.tool(Tool::Select);
        let s = h.app.sketch.as_mut().unwrap();
        s.selection = vec![SkSel::Point(p)];
        let id = s.feature;
        s.delete_selection(h.app.doc.sketch_mut(id).unwrap());
        assert_eq!(h.sketch().entities.len(), 1);
        assert!((h.sketch().line_length(0) - 40.0).abs() < 1e-3);
    }

    /// A 3D mouse moves the view while its cap is deflected and the window has focus, at the
    /// mapping's rate, and stops when the cap is released, goes quiet or focus is lost.
    #[test]
    fn a_3d_mouse_moves_the_view() {
        use anvil_3dmouse::{Axes, Event as M, Layout, Status};
        let mut h = Harness::new();
        h.app.camera.set_view(StdView::Front);
        h.app.camera.target = Vec3::ZERO;
        h.app.camera.half_height = 50.0;
        h.app.fit_pending = false;
        let ctx = h.ctx.clone();
        let connected =
            M::Status(Status::Connected { name: "SpaceMouse Compact".into(), layout: Layout::TwoButton });
        h.app.on_3d_mouse(&ctx, connected);
        assert_eq!(h.app.status, "3D mouse connected: SpaceMouse Compact");

        // Full deflection to the right for one frame pans one view height per second.
        h.app.on_3d_mouse(&ctx, M::Motion(Axes([1.0, 0.0, 0.0, 0.0, 0.0, 0.0])));
        h.step(vec![]);
        let dt = h.ctx.input(|i| i.stable_dt) as f64;
        let x = h.app.camera.target.x;
        assert!(dt > 0.0 && (x + dt * 100.0).abs() < 1e-6, "x {x}, dt {dt}");

        // Released: the view stays where it is.
        h.app.on_3d_mouse(&ctx, M::Motion(Axes::default()));
        h.step(vec![]);
        assert_eq!(h.app.camera.target.x, x);

        // Deflected but no report for longer than AT_REST_AFTER: taken to be at rest.
        h.app.on_3d_mouse(&ctx, M::Motion(Axes([0.0, 0.0, 0.0, 0.0, 1.0, 0.0])));
        let back = h.app.camera.back;
        for _ in 0..40 {
            h.step(vec![]);
        }
        let turned = h.app.camera.back;
        assert!((turned - back).length() > 0.1);
        for _ in 0..5 {
            h.step(vec![]);
        }
        assert_eq!(h.app.camera.back, turned);

        // Another window has the focus: nothing moves.
        h.app.on_3d_mouse(&ctx, M::Motion(Axes([1.0, 0.0, 0.0, 0.0, 0.0, 0.0])));
        let before = h.app.camera.target;
        for _ in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                focused: false,
                ..Default::default()
            };
            let app = &mut h.app;
            let _ = h.ctx.run(input, |ctx| app.frame(ctx));
        }
        assert_eq!(h.app.camera.target, before);
        assert_eq!(h.app.mouse3d.axes, Axes::default());

        h.app.on_3d_mouse(&ctx, M::Status(Status::Disconnected));
        assert_eq!(h.app.status, "3D mouse disconnected: SpaceMouse Compact");
        assert_eq!(h.app.mouse3d.axes, Axes::default());
    }

    /// 3D mouse buttons run their defaults, or what init.lua binds them to.
    #[test]
    fn a_3d_mouse_button_runs_its_command() {
        use anvil_3dmouse::{Event as M, Layout, Status};
        let mut h = Harness::new();
        let ctx = h.ctx.clone();
        let pro = M::Status(Status::Connected { name: "SpaceMouse Pro".into(), layout: Layout::Pro });
        h.app.on_3d_mouse(&ctx, pro);
        let press = |n: u16| M::Button { number: n, pressed: true };

        // T (button 3) is the top view by default; Fit (2) zooms to fit; Menu (1) opens the
        // command palette.
        h.app.on_3d_mouse(&ctx, press(3));
        assert!((h.app.camera.back - Vec3::Y).length() < 1e-9);
        h.step(vec![]);
        h.app.fit_pending = false;
        h.app.on_3d_mouse(&ctx, press(2));
        assert!(h.app.fit_pending);
        h.app.on_3d_mouse(&ctx, press(1));
        assert!(h.app.scripting.palette.is_some());
        h.app.scripting.palette = None;

        // init.lua rebinds T, switches Fit off and gives Esc a function.
        h.app
            .load_config_source(
                &ctx,
                r#"
                anvil.mouse_3d_button("t", "Front")
                anvil.mouse_3d_button("Fit", false)
                anvil.mouse_3d_button("Esc", function() anvil.status("esc!") end)
                "#,
            )
            .unwrap();
        h.app.on_3d_mouse(&ctx, press(3));
        assert!((h.app.camera.back - Vec3::Z).length() < 1e-9);
        h.step(vec![]);
        h.app.fit_pending = false;
        h.app.on_3d_mouse(&ctx, press(2));
        assert!(!h.app.fit_pending);
        h.app.on_3d_mouse(&ctx, press(23));
        assert_eq!(h.app.status, "esc!");
        // A release does nothing, and neither does a button with no default.
        h.app.on_3d_mouse(&ctx, M::Button { number: 3, pressed: false });
        h.app.on_3d_mouse(&ctx, press(24));
        assert_eq!(h.app.status, "esc!");
    }

    /// `anvil.opt.mouse_3d = false` stops the reader; the headless app never starts one.
    #[test]
    fn the_3d_mouse_option_starts_and_stops_the_reader() {
        let mut h = Harness::new();
        let ctx = h.ctx.clone();
        assert!(h.app.mouse3d.reader.is_none());
        h.app.enable_3d_mouse(&ctx);
        assert!(h.app.mouse3d.reader.is_some());
        h.app.load_config_source(&ctx, "anvil.opt.mouse_3d = false").unwrap();
        assert!(h.app.mouse3d.reader.is_none());
        h.app.load_config_source(&ctx, "").unwrap();
        assert!(h.app.mouse3d.reader.is_some());
    }
}
