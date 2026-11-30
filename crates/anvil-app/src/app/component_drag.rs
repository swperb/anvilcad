//! Dragging components in the assembly view, within the freedom their mates leave.
//!
//! This follows "Dragging components" in `docs/re/assemblies-and-mates.md`. A left-button
//! drag on a component is a move drag; with Shift it is a turn drag. The solving runs on a
//! worker thread that always works on the newest pointer position, so the UI never waits
//! for it; while dragging, the view moves the drawn components by their new placements
//! instead of rebuilding the combined body. Releasing the button makes one undo step;
//! Escape puts everything back.

use super::assembly::AsmSelection;
use super::AnvilApp;
use anvil_kernel::{Aabb, Frame, Mesh, Vec3};
use anvil_model::assembly::AssemblyDrag;
use anvil_model::mates::{DragGoal, DragRefusal};
use eframe::egui::{self, Pos2, Rect};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

/// How far a turn drag turns per pixel of pointer movement: half a degree.
const TURN_PER_PIXEL: f64 = std::f64::consts::PI / 360.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragMode {
    Move,
    Turn,
}

/// A component drag in progress.
pub(super) struct ComponentDrag {
    mode: DragMode,
    /// The dragged component's name, for the status bar.
    name: String,
    /// The drag as it began: which placement carries which part. Its solver runs on the
    /// worker.
    map: AssemblyDrag,
    start: Vec<Frame>,
    /// The newest placements from the worker.
    latest: Vec<Frame>,
    /// The grabbed point, in the dragged component's own coordinates, and where it was.
    point: Vec3,
    grab: Vec3,
    /// The centre of the dragged component's bounding box, in its own coordinates.
    pivot: Vec3,
    /// Where the button went down.
    press: Pos2,
    last_goal: Option<DragGoal>,
    /// To the worker; dropped when the button is released.
    tx: Option<Sender<DragGoal>>,
    rx: Receiver<Vec<Frame>>,
    thread: Option<JoinHandle<()>>,
    /// The view as the drag began, and which placement carries each vertex and edge.
    mesh: Mesh,
    vertex_carrier: Vec<Option<usize>>,
    edges: Vec<(Option<usize>, [Vec3; 2])>,
}

impl ComponentDrag {
    /// True once the button is released and the worker is finishing.
    fn released(&self) -> bool {
        self.tx.is_none()
    }

    /// Takes in what the worker has sent. Returns true when the placements changed, and
    /// whether the worker has finished.
    fn poll(&mut self) -> (bool, bool) {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(p) => {
                    changed |= p != self.latest;
                    self.latest = p;
                }
                Err(TryRecvError::Empty) => return (changed, false),
                Err(TryRecvError::Disconnected) => return (changed, true),
            }
        }
    }

    /// Waits for the worker to finish (the harness and tests).
    fn wait(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.poll();
    }

    /// The view's mesh and edges with every component where the worker last put it.
    fn view(&self) -> (Mesh, Vec<[Vec3; 2]>) {
        let moves: Vec<Option<(Frame, Frame)>> =
            self.start.iter().zip(&self.latest).map(|(a, b)| (a != b).then_some((*a, *b))).collect();
        let local_dir = |f: &Frame, d: Vec3| anvil_kernel::v3(d.dot(f.x), d.dot(f.y), d.dot(f.z));
        let mut mesh = self.mesh.clone();
        for (i, carrier) in self.vertex_carrier.iter().enumerate() {
            if let Some((from, to)) = carrier.and_then(|c| moves.get(c).copied().flatten()) {
                mesh.positions[i] = to.to_world3(from.to_local3(mesh.positions[i]));
                mesh.normals[i] = to.dir_to_world(local_dir(&from, mesh.normals[i]));
            }
        }
        let edges = self
            .edges
            .iter()
            .map(|(carrier, seg)| match carrier.and_then(|c| moves.get(c).copied().flatten()) {
                Some((from, to)) => seg.map(|p| to.to_world3(from.to_local3(p))),
                None => *seg,
            })
            .collect();
        (mesh, edges)
    }
}

/// Runs the drag's solver: each turn it takes the newest goal, skipping any it has not
/// started on, and sends back the placements.
fn worker(mut drag: AssemblyDrag, rx: Receiver<DragGoal>, tx: Sender<Vec<Frame>>, ctx: egui::Context) {
    while let Ok(mut goal) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            goal = newer;
        }
        let placements = drag.drag.to(goal).to_vec();
        if tx.send(placements).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// What the status bar says when a component cannot be dragged.
fn refusal(name: &str, why: DragRefusal) -> String {
    match why {
        DragRefusal::Fixed => format!("{name} is fixed, so it cannot be dragged. Use Float to let it move."),
        DragRefusal::FullyDefined => format!(
            "{name} is fully defined by its mates, so it cannot be dragged. Delete or suppress a mate to free it."
        ),
        DragRefusal::OverDefined => {
            format!("{name} is over defined, so it cannot be dragged. Fix its mate errors first.")
        }
        DragRefusal::Missing => format!("{name} is not in the assembly any more."),
    }
}

/// "1 way" or "3 ways".
fn ways(n: usize) -> String {
    if n == 1 {
        "1 way".into()
    } else {
        format!("{n} ways")
    }
}

impl AnvilApp {
    /// True while a component is being dragged, or its drag is finishing.
    pub(super) fn dragging_component(&self) -> bool {
        self.asm.as_ref().is_some_and(|s| s.drag.is_some())
    }

    /// Starts dragging the component under `at` (screen position, where the button went
    /// down). Returns false when there is no component there.
    pub(super) fn start_component_drag(
        &mut self,
        ctx: &egui::Context,
        at: Pos2,
        rect: Rect,
        mode: DragMode,
    ) -> bool {
        let (o, d) = self.camera.ray(at, rect);
        let Some(hit) = self.state.body.raycast(o, d) else { return false };
        let Some(s) = &mut self.asm else { return false };
        let Some((path, _)) = s.face(hit.tag.id) else { return false };
        let Some(&top) = path.first() else { return false };
        s.selection = AsmSelection::Component(top);
        self.scene_dirty = true;
        let started = s.asm.start_drag(&mut s.parts, &path);
        // The name of what is dragged: inside a flexible subassembly, its own component.
        let dragged_path = match &started {
            Ok(m) => match m.dragged(&s.asm) {
                Some((t, Some(child))) => vec![t, child],
                Some((t, None)) => vec![t],
                None => vec![top],
            },
            Err(_) => vec![top],
        };
        let name = s.path_label(&dragged_path);
        let map = match started {
            Ok(m) => m,
            Err(why) => {
                self.status = refusal(&name, why);
                return true;
            }
        };
        let start = map.drag.start().to_vec();
        let index = map.drag.component();
        let carrier_of: Vec<Option<usize>> = s.faces.iter().map(|(p, _)| map.carrier(&s.asm, p)).collect();
        let mesh = s.mesh.clone();
        let vertex_carrier: Vec<Option<usize>> = mesh
            .faces
            .iter()
            .map(|f| s.face_index(*f).and_then(|k| carrier_of.get(k).copied().flatten()))
            .collect();
        let edges = s.edges.iter().map(|(p, e)| (map.carrier(&s.asm, p), e.seg)).collect();
        let frame = start[index];
        let mut bounds = Aabb::empty();
        for (p, c) in mesh.positions.iter().zip(&vertex_carrier) {
            if *c == Some(index) {
                bounds.add(frame.to_local3(*p));
            }
        }
        let pivot = if bounds.is_empty() { Vec3::ZERO } else { bounds.center() };
        let point = frame.to_local3(hit.point);
        let freedom = map.drag.freedom();
        let (to_worker, from_ui) = channel();
        let (to_ui, from_worker) = channel();
        let ctx = ctx.clone();
        let solver = map.clone();
        let thread = std::thread::Builder::new()
            .name("component drag".into())
            .spawn(move || worker(solver, from_ui, to_ui, ctx));
        let Ok(thread) = thread else {
            self.status =
                format!("{name} cannot be dragged: no thread is free to solve its mates. Try again.");
            return true;
        };
        s.drag = Some(ComponentDrag {
            mode,
            name: name.clone(),
            latest: start.clone(),
            start,
            map,
            point,
            grab: hit.point,
            pivot,
            press: at,
            last_goal: None,
            tx: Some(to_worker),
            rx: from_worker,
            thread: Some(thread),
            mesh,
            vertex_carrier,
            edges,
        });
        let verb = if mode == DragMode::Turn { "Turning" } else { "Dragging" };
        self.status = format!(
            "{verb} {name}: it can move in {}. Release to place it, or press Esc to put it back.",
            ways(freedom)
        );
        true
    }

    /// Sends the pointer's position to the drag's worker.
    pub(super) fn update_component_drag(&mut self, pointer: Pos2, rect: Rect) {
        let ppu = self.camera.pixels_per_unit(rect);
        let (right, up) = (self.camera.right, self.camera.up);
        let Some(d) = self.asm.as_mut().and_then(|s| s.drag.as_mut()) else { return };
        if d.released() {
            return;
        }
        let (dx, dy) = ((pointer.x - d.press.x) as f64, (pointer.y - d.press.y) as f64);
        let goal = match d.mode {
            DragMode::Move => {
                DragGoal::Move { point: d.point, target: d.grab + right * (dx / ppu) - up * (dy / ppu) }
            }
            // Across the screen turns about its vertical axis, up and down about its
            // horizontal one; the near side follows the pointer.
            DragMode::Turn => {
                DragGoal::Turn { pivot: d.pivot, turn: (up * dx + right * dy) * TURN_PER_PIXEL }
            }
        };
        if d.last_goal != Some(goal) {
            d.last_goal = Some(goal);
            if let Some(tx) = &d.tx {
                let _ = tx.send(goal);
            }
        }
    }

    /// Every frame while dragging: shows the newest placements, and once the button is
    /// released and the worker has finished, takes them into the assembly.
    pub(super) fn component_drag_tick(&mut self) {
        let Some(d) = self.asm.as_mut().and_then(|s| s.drag.as_mut()) else { return };
        let (changed, finished) = d.poll();
        if changed {
            let (mesh, edges) = d.view();
            self.mesh = mesh;
            self.edges = edges;
            self.scene_dirty = true;
        }
        if finished && d.released() {
            self.finish_component_drag();
        }
    }

    /// Releases the button: the worker finishes the last position, then the drag ends.
    pub(super) fn release_component_drag(&mut self) {
        if let Some(d) = self.asm.as_mut().and_then(|s| s.drag.as_mut()) {
            d.tx = None;
        }
        self.component_drag_tick();
    }

    /// Waits for a released drag to finish (the harness and tests).
    pub(super) fn finish_component_drag_now(&mut self) {
        if let Some(d) = self.asm.as_mut().and_then(|s| s.drag.as_mut()) {
            if d.released() {
                d.wait();
                self.finish_component_drag();
            }
        }
    }

    /// Takes the drag's placements into the assembly as one undo step, and solves.
    fn finish_component_drag(&mut self) {
        let Some(s) = &mut self.asm else { return };
        let Some(d) = s.drag.take() else { return };
        if d.latest == d.start {
            self.show_assembly_scene();
            self.status = format!("{} did not move", d.name);
            return;
        }
        d.map.apply(&mut s.asm, &d.latest);
        self.assembly_commit();
        self.refresh_assembly();
        if self.status.starts_with("Mates solved") {
            let verb = if d.mode == DragMode::Turn { "Turned" } else { "Moved" };
            self.status = format!("{verb} {}", d.name);
        }
    }

    /// Escape during a drag: everything goes back where it was, with no undo step.
    pub(super) fn cancel_component_drag(&mut self) {
        let Some(d) = self.asm.as_mut().and_then(|s| s.drag.take()) else { return };
        // Dropping the drag drops the channels, which ends the worker.
        self.show_assembly_scene();
        self.status = format!("Drag cancelled; {} is back where it was", d.name);
    }
}

#[cfg(test)]
mod tests {
    use crate::headless::Headless;
    use anvil_kernel::{v2, v3, Frame, Vec3};
    use anvil_model::assembly::{MateEntity, MateRef};
    use anvil_model::{
        BodyOp, Dim, Document, EndCondition, ExtrudeFeature, FeatureKind, PlaneRef, SketchFeature,
    };
    use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2};
    use std::path::PathBuf;

    fn block(w: f64, d: f64, h: f64) -> Document {
        let mut doc = Document::new();
        let mut sf = SketchFeature::new(PlaneRef::Front);
        sf.sketch.add_rectangle(v2(0.0, 0.0), v2(w, d));
        let sk = doc.add_feature(FeatureKind::Sketch(sf));
        doc.add_feature(FeatureKind::Extrude(ExtrudeFeature {
            sketch: sk,
            end: EndCondition::Blind,
            depth: Dim::Value(h),
            reverse: false,
            op: BodyOp::Boss,
            ..Default::default()
        }));
        doc
    }

    fn parts() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("anvil-drag-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        block(40.0, 30.0, 10.0).save(&dir.join("base.anvprt")).expect("save");
        block(10.0, 10.0, 10.0).save(&dir.join("cube.anvprt")).expect("save");
        dir
    }

    /// The face of component `comp` whose outward normal in the assembly is `n`.
    fn face(h: &Headless, comp: u32, n: Vec3) -> MateRef {
        let s = h.app.asm.as_ref().expect("assembly");
        let f = s
            .body
            .polygons
            .iter()
            .filter(|p| (p.normal - n).length() < 1e-9)
            .filter_map(|p| s.face(p.tag.id))
            .find(|(c, _)| c == &[comp])
            .map(|(_, f)| f)
            .expect("face");
        MateRef::at(&[comp], MateEntity::Face(f))
    }

    /// A left-button drag with Shift held, through the harness's own command.
    fn shift_drag(h: &mut Headless, from: Pos2, to: Pos2) {
        let out = h.command(&serde_json::json!({
            "cmd": "drag",
            "from": {"x": from.x, "y": from.y},
            "to": {"x": to.x, "y": to.y},
            "steps": 10,
            "modifiers": ["shift"],
        }));
        assert_eq!(out["ok"], true, "{out}");
    }

    fn placement(h: &Headless, id: u32) -> Frame {
        h.app.asm.as_ref().and_then(|s| s.asm.component(id)).map(|c| c.placement).expect("component")
    }

    fn undo_depth(h: &Headless) -> usize {
        h.app.asm.as_ref().map(|s| s.undo.len()).unwrap_or(0)
    }

    /// A base, fixed, and a cube on it whose bottom sits on the base's top and whose left
    /// face is flush with the base's: the cube can only slide along y.
    fn slider() -> (Headless, u32, u32, PathBuf) {
        let dir = parts();
        let mut h = Headless::new();
        h.app.new_assembly();
        let base = h.app.insert_part_at(&dir.join("base.anvprt"), None).expect("base");
        let cube = h.app.insert_part_at(&dir.join("cube.anvprt"), Some(v3(3.0, 8.0, 25.0))).expect("cube");
        h.settle();
        for (a, b) in [(Vec3::Z, -Vec3::Z), (-Vec3::X, -Vec3::X)] {
            h.app.start_mate();
            let (ra, rb) = (face(&h, base, a), face(&h, cube, b));
            h.app.mate_pick(ra);
            h.app.mate_pick(rb);
            h.app.apply_mate().expect("mate");
            h.settle();
        }
        h.app.fit_pending = true;
        h.settle();
        (h, base, cube, dir)
    }

    /// What a pointer movement from `from` to `to` asks of a move drag, in the model: the
    /// offset in the plane facing the view.
    fn offset(h: &Headless, from: Pos2, to: Pos2) -> Vec3 {
        let ppu = h.app.camera.pixels_per_unit(h.app.viewport_rect());
        let (dx, dy) = ((to.x - from.x) as f64, (to.y - from.y) as f64);
        h.app.camera.right * (dx / ppu) - h.app.camera.up * (dy / ppu)
    }

    #[test]
    fn dragging_a_slider_moves_it_along_its_slide_as_one_undo_step() {
        let (mut h, base, cube, dir) = slider();
        let start = placement(&h, cube);
        assert!((start.origin - v3(0.0, 8.0, 10.0)).length() < 1e-9, "{:?}", start.origin);
        let undo = undo_depth(&h);

        // Grab the middle of the cube's top and pull it along and across the screen: in
        // this view the pointer's movement is along y, and across it.
        let from = h.app.project(v3(5.0, 13.0, 20.0));
        let to = h.app.project(v3(5.0, 33.0, 20.0)) + eframe::egui::vec2(0.0, -30.0);
        h.drag(from, to, PointerButton::Primary, 12);
        let end = placement(&h, cube);
        let along = offset(&h, from, to).y;
        assert!(along > 5.0, "{along}");
        // Only the slide is taken, exactly, and nothing turns.
        assert!((end.origin - v3(0.0, 8.0 + along, 10.0)).length() < 1e-9, "{:?} vs {along}", end.origin);
        assert!((end.x - Vec3::X).length() < 1e-12 && (end.z - Vec3::Z).length() < 1e-12);
        assert_eq!(placement(&h, base), Frame::WORLD);
        assert!(h.app.status.starts_with("Moved cube<1>"), "{}", h.app.status);
        let s = h.app.asm.as_ref().expect("assembly");
        assert!(s.status.ok(), "{:?}", s.status);
        // One undo step for the whole drag, and undo puts it back.
        assert_eq!(undo_depth(&h), undo + 1);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(placement(&h, cube), start);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn escape_puts_a_drag_back_and_fixed_parts_say_why_they_stay() {
        let (mut h, base, cube, dir) = slider();
        let start = placement(&h, cube);
        let undo = undo_depth(&h);
        let from = h.app.project(v3(5.0, 13.0, 20.0));
        let to = h.app.project(v3(5.0, 30.0, 20.0));
        h.step(vec![Event::PointerMoved(from)]);
        h.step(vec![Event::PointerButton {
            pos: from,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        for k in 1..=8 {
            h.step(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 8.0))]);
        }
        assert!(h.app.dragging_component());
        assert!(h.app.status.starts_with("Dragging cube<1>: it can move in 1 way."), "{}", h.app.status);
        h.key(Key::Escape, Modifiers::NONE);
        h.step(vec![Event::PointerButton {
            pos: to,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        h.settle();
        assert!(!h.app.dragging_component());
        assert_eq!(placement(&h, cube), start);
        assert_eq!(undo_depth(&h), undo);
        assert!(h.app.status.starts_with("Drag cancelled; cube<1> is back"), "{}", h.app.status);

        // The base is fixed: it stays, and the status bar says why.
        let on_base = h.app.project(v3(30.0, 25.0, 10.0));
        h.drag(on_base, on_base + eframe::egui::vec2(60.0, 40.0), PointerButton::Primary, 6);
        assert_eq!(placement(&h, base), Frame::WORLD);
        assert_eq!(undo_depth(&h), undo);
        assert_eq!(h.app.status, "base<1> is fixed, so it cannot be dragged. Use Float to let it move.");

        // A turn drag cannot turn the slider: it does not move.
        shift_drag(&mut h, from, to);
        assert_eq!(placement(&h, cube), start);
        assert_eq!(undo_depth(&h), undo);
        assert_eq!(h.app.status, "cube<1> did not move");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_floating_cube_slides_with_the_pointer_and_turns_with_shift() {
        let dir = parts();
        let mut h = Headless::new();
        h.app.new_assembly();
        h.app.insert_part_at(&dir.join("base.anvprt"), None).expect("base");
        let cube = h.app.insert_part_at(&dir.join("cube.anvprt"), Some(v3(60.0, 0.0, 0.0))).expect("cube");
        h.app.fit_pending = true;
        h.settle();
        let start = placement(&h, cube);
        let from = h.app.project(v3(65.0, 5.0, 10.0));
        let to = from + eframe::egui::vec2(-40.0, 25.0);
        h.drag(from, to, PointerButton::Primary, 10);
        let end = placement(&h, cube);
        let want = start.origin + offset(&h, from, to);
        assert!((end.origin - want).length() < 1e-9, "{:?} vs {want:?}", end.origin);
        assert!((end.x - Vec3::X).length() < 1e-12 && (end.z - Vec3::Z).length() < 1e-12);

        // Shift-drag across the screen turns it about the screen's vertical axis through
        // its centre, half a degree per pixel.
        let centre = end.to_world3(v3(5.0, 5.0, 5.0));
        let at = h.app.project(end.to_world3(v3(5.0, 5.0, 10.0)));
        shift_drag(&mut h, at, at + eframe::egui::vec2(60.0, 0.0));
        let turned = placement(&h, cube);
        assert!((turned.to_world3(v3(5.0, 5.0, 5.0)) - centre).length() < 1e-9);
        let up = h.app.camera.up;
        let angle = 60.0 * std::f64::consts::PI / 360.0;
        // The cube's axes turned by `angle` about the screen's up direction.
        let rot =
            |v: Vec3| v * angle.cos() + up.cross(v) * angle.sin() + up * up.dot(v) * (1.0 - angle.cos());
        assert!((turned.x - rot(end.x)).length() < 1e-9, "{:?} vs {:?}", turned.x, rot(end.x));
        assert!((turned.z - rot(end.z)).length() < 1e-9);
        assert!(h.app.status.starts_with("Turned cube<1>"), "{}", h.app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
