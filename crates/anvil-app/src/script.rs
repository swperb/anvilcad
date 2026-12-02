//! Lua configuration and scripting: `init.lua` sets options, theme colours, key bindings and
//! user commands, and scripts and commands drive the app through the `anvil` table. See
//! docs/SCRIPTING.md for the user-facing reference.
//!
//! `init.lua` only declares things (it runs when the app starts and whenever the file
//! changes). Calls that change the model, such as `anvil.run` or `anvil.extrude`, exist only
//! while a command, key binding or script runs: they are scoped functions over a [`Host`],
//! the app, so the engine never holds on to it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::Color32;
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Table, Value, VmState};

use crate::keymap::{self, Chord};

/// The `anvil` table before `init.lua` runs.
const PRELUDE: &str = r#"
anvil = {
  opt = {},
  theme = { light = {}, dark = {} },
  leader = nil,
  _keys = {},
  _commands = {},
  _buttons = {},
}
function anvil.key(keys, action, description)
  if type(keys) ~= "string" then error("anvil.key: the first argument is the keys, such as \"ctrl+e\"", 2) end
  if type(action) ~= "string" and type(action) ~= "function" then
    error("anvil.key: the second argument is a command name or a function", 2)
  end
  table.insert(anvil._keys, { keys = keys, action = action, description = description or "" })
end
function anvil.mouse_3d_button(button, action, description)
  if type(button) ~= "string" then error("anvil.mouse_3d_button: the first argument is the button, such as \"Fit\" or \"Button 3\"", 2) end
  if action ~= false and type(action) ~= "string" and type(action) ~= "function" then
    error("anvil.mouse_3d_button: the second argument is a command name, a function, or false for nothing", 2)
  end
  table.insert(anvil._buttons, { button = button, action = action, description = description or "" })
end
function anvil.command(name, fn, opts)
  if type(name) ~= "string" or name == "" then error("anvil.command: the first argument is the command's name", 2) end
  if type(fn) ~= "function" then error("anvil.command: the second argument is a function", 2) end
  opts = opts or {}
  table.insert(anvil._commands, { name = name, fn = fn, description = opts.description or "" })
end
"#;

/// Options `anvil.opt` accepts, with what each takes (for error messages and the docs).
pub const OPTIONS: &[(&str, &str)] = &[
    ("theme", "\"light\" or \"dark\""),
    ("ui_scale", "a number from 0.5 to 3, such as 1.25"),
    ("font", "the path of a .ttf or .otf file for the interface"),
    ("mono_font", "the path of a .ttf or .otf file for numbers and code"),
    ("material", "a library material for new parts, such as \"6061 Alloy\""),
    ("template", "a part template (.anvprtdot) new parts start from"),
    ("open", "what opens at launch with no file given: a path, or \"sample\""),
    ("view", "the starting view: front, back, left, right, top, bottom or isometric"),
    ("edges", "true to draw model edges (Shaded with edges), false for shaded only"),
    ("snap_px", "the sketch snap and pick radius in pixels, 2 to 40"),
    (
        "autosave",
        "minutes between autosaves of unsaved work, 0.5 to 60, or 0 to turn autosave off (2 is the default)",
    ),
    ("mouse_3d", "true to navigate with a 3D mouse (the default), false to leave the device alone"),
    ("mouse_3d_speed", "the 3D mouse speed, 0.1 to 10 (1 is the default)"),
    (
        "mouse_3d_invert",
        "a list of 3D mouse axes to reverse, from \"tx\", \"ty\", \"tz\", \"rx\", \"ry\", \"rz\"",
    ),
];

/// The 3D mouse axes `anvil.opt.mouse_3d_invert` names, in [`anvil_3dmouse::Axes`] order.
pub const MOUSE_3D_AXES: [&str; 6] = ["tx", "ty", "tz", "rx", "ry", "rz"];

/// Colours `anvil.theme.light` and `anvil.theme.dark` accept; the names are [`crate::theme::Palette`]'s.
pub const THEME_COLORS: &[&str] = &[
    "chrome",
    "panel",
    "inset",
    "border",
    "text",
    "text_weak",
    "hover",
    "accent",
    "on_accent",
    "select_fill",
    "select",
    "error",
    "warning",
    "ok",
    "view_top",
    "view_bottom",
    "float_fill",
];

/// Model colours `anvil.theme` accepts directly (both themes).
pub const MODEL_COLORS: &[&str] = &["body", "hover_face", "selected_face", "edge", "failed_face"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub dark: Option<bool>,
    pub ui_scale: Option<f32>,
    pub font: Option<PathBuf>,
    pub mono_font: Option<PathBuf>,
    pub material: Option<String>,
    pub template: Option<PathBuf>,
    /// A path, or `"sample"`.
    pub open: Option<String>,
    pub view: Option<String>,
    pub edges: Option<bool>,
    pub snap_px: Option<f64>,
    /// Minutes between autosaves; 0 turns autosave off.
    pub autosave: Option<f64>,
    pub mouse_3d: Option<bool>,
    pub mouse_3d_speed: Option<f64>,
    /// Reversed axes, in [`MOUSE_3D_AXES`] order.
    pub mouse_3d_invert: Option<[bool; 6]>,
}

/// Colour overrides from `anvil.theme`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeOverrides {
    pub light: Vec<(String, Color32)>,
    pub dark: Vec<(String, Color32)>,
    /// body, hover_face, selected_face, edge, failed_face, as linear 0..1 RGB.
    pub model: Vec<(String, [f32; 3])>,
}

impl ThemeOverrides {
    pub fn is_empty(&self) -> bool {
        self.light.is_empty() && self.dark.is_empty() && self.model.is_empty()
    }
}

/// What a binding or command does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// A built-in command, by name.
    Builtin(String),
    /// A Lua function: the index in `anvil._keys`.
    Lua(usize),
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub keys: String,
    pub sequence: Vec<Chord>,
    pub action: Action,
    pub description: String,
}

/// What a 3D mouse button does, from `anvil.mouse_3d_button`.
#[derive(Clone, Debug)]
pub struct ButtonBinding {
    /// The button as written: a label such as "Fit", or "Button 3".
    pub button: String,
    /// `None` to do nothing (the button's default is switched off). A Lua action is the
    /// index in `anvil._buttons`.
    pub action: Option<Action>,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct UserCommand {
    pub name: String,
    pub description: String,
    /// Its index in `anvil._commands`.
    index: usize,
}

/// What `init.lua` declared.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub options: Options,
    pub theme: ThemeOverrides,
    pub bindings: Vec<Binding>,
    pub commands: Vec<UserCommand>,
    pub buttons: Vec<ButtonBinding>,
}

/// Where `init.lua` lives: `$ANVILCAD_CONFIG` if set; otherwise `%APPDATA%\AnvilCAD\init.lua`
/// on Windows and `$XDG_CONFIG_HOME/anvilcad/init.lua` (default `~/.config/anvilcad/init.lua`)
/// on Linux and macOS. `env` reads an environment variable.
pub fn config_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |k: &str| env(k).filter(|v| !v.is_empty());
    if let Some(p) = set("ANVILCAD_CONFIG") {
        return Some(PathBuf::from(p));
    }
    if cfg!(windows) {
        return set("APPDATA").map(|d| Path::new(&d).join("AnvilCAD").join("init.lua"));
    }
    let base = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| Path::new(&h).join(".config")))?;
    Some(base.join("anvilcad").join("init.lua"))
}

/// The default config path for this process.
pub fn default_config_path() -> Option<PathBuf> {
    config_path(|k| std::env::var(k).ok())
}

/// What scripts can do to the app. The app implements it; tests can use a fake.
pub trait Host {
    /// Runs a built-in command by its name (see `docs/SCRIPTING.md`).
    fn run_builtin(&mut self, name: &str) -> Result<(), String>;
    /// The app's state, as the headless harness's `state` command reports it.
    fn state(&self) -> serde_json::Value;
    /// Starts a new part. Refuses if there are unsaved changes, unless `force`.
    fn new_part(&mut self, force: bool) -> Result<(), String>;
    /// Opens a file. Refuses if there are unsaved changes, unless `force`.
    fn open(&mut self, path: &Path, force: bool) -> Result<(), String>;
    fn save(&mut self, path: Option<&Path>) -> Result<(), String>;
    fn export(&mut self, path: &Path) -> Result<(), String>;
    /// Sets (or adds) a global variable, then rebuilds.
    fn set_variable(&mut self, name: &str, expr: &str) -> Result<(), String>;
    fn set_material(&mut self, name: &str) -> Result<(), String>;
    /// Sets a feature's dimension (`depth`, `angle`, `radius`...) to a number or an
    /// equation, then rebuilds. `feature` is the feature's id or its name.
    fn set_dimension(&mut self, feature: &str, dimension: &str, value: &str) -> Result<(), String>;
    /// Deletes a feature (by id or name) and the features that depend on it, then rebuilds.
    /// Returns the ids of every feature removed.
    fn delete_feature(&mut self, feature: &str) -> Result<Vec<u32>, String>;
    /// Adds a sketch and returns its feature id.
    fn add_sketch(&mut self, spec: &SketchSpec) -> Result<u32, String>;
    /// Adds an extrusion and returns its feature id.
    fn add_extrude(&mut self, spec: &ExtrudeSpec) -> Result<u32, String>;
    /// Adds a revolve and returns its feature id.
    fn add_revolve(&mut self, spec: &RevolveSpec) -> Result<u32, String>;
    /// Adds a fillet or chamfer on the edges through the given points; returns its id.
    fn add_blend(&mut self, spec: &BlendSpec) -> Result<u32, String>;
    /// Adds a shell, opening the faces through the given points; returns its id.
    fn add_shell(&mut self, spec: &ShellSpec) -> Result<u32, String>;
    /// Adds a mirror of features about a plane; returns its id.
    fn add_mirror(&mut self, spec: &MirrorSpec) -> Result<u32, String>;
    /// Adds a linear pattern of features; returns its id.
    fn add_pattern(&mut self, spec: &PatternSpec) -> Result<u32, String>;
    /// Adds a circular pattern of features; returns its id.
    fn add_circular_pattern(&mut self, spec: &CircularSpec) -> Result<u32, String>;
    /// Adds holes at a sketch's points; returns its id.
    fn add_hole(&mut self, spec: &HoleSpec) -> Result<u32, String>;
    /// Adds a draft on the faces through the given points; returns its id.
    fn add_draft(&mut self, spec: &DraftSpec) -> Result<u32, String>;
    /// Adds a rib from a sketch; returns its id.
    fn add_rib(&mut self, spec: &RibSpec) -> Result<u32, String>;
    /// Combines bodies; returns the feature's id.
    fn add_combine(&mut self, spec: &CombineSpec) -> Result<u32, String>;
    /// Splits bodies along planes; returns the feature's id.
    fn add_split(&mut self, spec: &SplitSpec) -> Result<u32, String>;
    /// Adds a reference plane offset from another; returns its id.
    fn add_plane(&mut self, spec: &PlaneDef) -> Result<u32, String>;
    /// Starts a new, empty assembly. Refuses if there are unsaved changes, unless `force`.
    fn new_assembly(&mut self, force: bool) -> Result<(), String>;
    /// Inserts a part into the open assembly; returns the component's id.
    fn insert_component(&mut self, spec: &InsertSpec) -> Result<u32, String>;
    /// Adds a mate between two components and solves; returns the mate's id.
    fn add_mate(&mut self, spec: &MateSpec) -> Result<u32, String>;
    /// Checks the open assembly for interference and shows the result in the
    /// Interference panel; returns the findings (see `docs/SCRIPTING.md`).
    fn interference(&mut self, spec: &InterferenceSpec) -> Result<serde_json::Value, String>;
    /// Makes a subassembly of the open assembly flexible or rigid and solves.
    fn set_flexible(&mut self, component: &str, flexible: bool) -> Result<(), String>;
    /// The open assembly's bill of materials in a view: `top`, `parts` or `indented`;
    /// also written to the file `csv` as CSV when that is given.
    fn bom(&mut self, view: &str, csv: Option<&str>) -> Result<serde_json::Value, String>;
    fn set_status(&mut self, text: &str);
}

/// A sketch from `anvil.sketch{...}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SketchSpec {
    /// `front`, `top`, `right`, or a feature's end or start face.
    pub plane: PlaneSpec,
    /// Corner rectangles: x0, y0, x1, y1.
    pub rects: Vec<[f64; 4]>,
    /// Circles: centre x, centre y, radius.
    pub circles: Vec<[f64; 3]>,
    /// Chains of straight lines through these points; repeat the first point to close one.
    pub polylines: Vec<Vec<[f64; 2]>>,
    /// Arcs through three points: start x, y, a point on the arc x, y, end x, y.
    pub arcs: Vec<[f64; 6]>,
    /// Ellipses: centre x, y, first radius, second radius, angle of the first axis in
    /// degrees.
    pub ellipses: Vec<[f64; 5]>,
    /// Partial ellipses: an ellipse as above, then points in the directions of its start
    /// and its end from the centre (x, y, x, y); it runs counter-clockwise between them.
    pub partial_ellipses: Vec<[f64; 9]>,
    /// Splines through points, each a list of x, y (two or more).
    pub splines: Vec<Vec<[f64; 2]>>,
    /// Control point splines, each a list of control points x, y (four or more).
    pub control_splines: Vec<Vec<[f64; 2]>>,
    /// Free points, such as where holes go: x, y.
    pub points: Vec<[f64; 2]>,
    /// Text: its anchor x, y and what it says and how.
    pub texts: Vec<([f64; 2], anvil_sketch::text::SketchText)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum PlaneSpec {
    #[default]
    Front,
    Top,
    Right,
    /// The end (or, with `start`, the start) cap of an extrusion.
    Face {
        feature: u32,
        start: bool,
    },
}

/// An extrusion from `anvil.extrude{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrudeSpec {
    pub sketch: u32,
    pub depth: Depth,
    pub cut: bool,
    pub reverse: bool,
    /// A boss that makes a body of its own instead of joining the part.
    pub separate: bool,
}

/// A revolve from `anvil.revolve{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct RevolveSpec {
    pub sketch: u32,
    /// The axis as a line in the sketch's coordinates: x0, y0, x1, y1. A line of the
    /// sketch there is used, or a centerline is added.
    pub axis: [f64; 4],
    /// Degrees: a number or an equation. Never `ThroughAll`.
    pub angle: Depth,
    pub cut: bool,
}

/// A fillet or chamfer from `anvil.fillet{...}` or `anvil.chamfer{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlendSpec {
    /// A point on each edge, in model coordinates (mm).
    pub edges: Vec<[f64; 3]>,
    /// The radius, or the chamfer's distance: a number or an equation.
    pub size: Depth,
    pub chamfer: bool,
}

/// A shell from `anvil.shell{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellSpec {
    /// A point on each face to open, in model coordinates (mm). None makes a closed hollow.
    pub remove: Vec<[f64; 3]>,
    pub thickness: Depth,
}

/// A plane for a mirror: a standard plane, or the flat face through a point.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanePick {
    Front,
    Top,
    Right,
    /// The flat face of the part through this point (model coordinates, mm).
    Face([f64; 3]),
    /// A reference plane feature, by id or name.
    Feature(String),
}

/// A component from `anvil.insert{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct InsertSpec {
    /// The part (`.anvprt`) or assembly (`.anvasm`) file.
    pub path: PathBuf,
    /// Where its origin goes, in assembly coordinates (mm); beside the others if not given.
    /// The first component is fixed at the assembly's origin.
    pub at: Option<[f64; 3]>,
    /// For an assembly: insert it flexible rather than rigid.
    pub flexible: bool,
}

/// One side of a mate.
#[derive(Clone, Debug, PartialEq)]
pub enum MateSide {
    /// The component face through this point, in assembly coordinates (mm).
    Face([f64; 3]),
    /// A standard plane of a component (by id or name), or of the assembly when `None`.
    Plane { component: Option<String>, plane: PlanePick },
}

/// A mate from `anvil.mate{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct MateSpec {
    /// coincident, concentric, parallel, perpendicular, tangent, distance, angle,
    /// limit distance, limit angle, width, gear, rack (rack and pinion) or screw.
    pub kind: String,
    pub a: MateSide,
    pub b: MateSide,
    /// A width mate's second face on each side.
    pub a2: Option<MateSide>,
    pub b2: Option<MateSide>,
    /// The distance (mm) or angle (degrees), for those kinds.
    pub value: Option<f64>,
    /// A limit's range: mm, or degrees.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// A gear mate's two sizes.
    pub ratio: Option<[f64; 2]>,
    /// A rack's travel per turn of its pinion (mm).
    pub travel: Option<f64>,
    /// A screw's advance per turn (mm).
    pub pitch: Option<f64>,
    pub flip: bool,
    /// Gears, racks and screws: the other way.
    pub reverse: bool,
    /// aligned, anti-aligned or closest (the default).
    pub align: Option<String>,
}

/// An interference check from `anvil.interference{...}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InterferenceSpec {
    /// Also report pairs at most this far apart (mm).
    pub clearance: Option<f64>,
    /// Also report pairs that touch without overlapping.
    pub touching: bool,
    /// Check hidden components too.
    pub hidden: bool,
    /// Only these components (ids or names): the pairs involving the one given, or the
    /// pairs among several. Every pair when empty.
    pub components: Vec<String>,
    /// Check each subassembly as one component instead of seeing through it.
    pub whole_subassemblies: bool,
}

/// A reference plane from `anvil.plane{...}`: parallel to `from`, `offset` away.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaneDef {
    pub from: PlanePick,
    /// mm or an equation; 0 makes a plane on `from` itself.
    pub offset: Depth,
    /// Put it on the other side of `from`.
    pub flip: bool,
}

/// A direction: a model axis, or any vector.
#[derive(Clone, Debug, PartialEq)]
pub enum DirPick {
    X,
    Y,
    Z,
    Vector([f64; 3]),
}

/// A mirror from `anvil.mirror{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorSpec {
    /// Feature ids or names.
    pub features: Vec<String>,
    pub plane: PlanePick,
}

/// One direction of a linear pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct PatternRun {
    pub direction: DirPick,
    pub spacing: Depth,
    pub count: Depth,
}

/// A linear pattern from `anvil.pattern{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct PatternSpec {
    pub features: Vec<String>,
    pub first: PatternRun,
    pub second: Option<PatternRun>,
}

/// A circular pattern from `anvil.circular_pattern{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct CircularSpec {
    pub features: Vec<String>,
    /// A model axis, or a line through `through` along a direction.
    pub axis: DirPick,
    /// The point the axis passes through.
    pub through: [f64; 3],
    pub count: Depth,
    /// The total angle the instances spread over, degrees; 360 if not given.
    pub angle: Depth,
}

/// Holes from `anvil.hole{...}`, one at each free point of a sketch.
#[derive(Clone, Debug, PartialEq)]
pub struct HoleSpec {
    pub sketch: u32,
    pub diameter: Depth,
    /// mm, an equation, or `ThroughAll`.
    pub depth: Depth,
    /// Counterbore diameter and depth.
    pub counterbore: Option<(Depth, Depth)>,
    /// Countersink diameter and angle (degrees).
    pub countersink: Option<(Depth, Depth)>,
}

/// A draft from `anvil.draft{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct DraftSpec {
    /// The neutral plane, which keeps its size.
    pub neutral: PlanePick,
    /// A point on each face to draft, in model coordinates (mm).
    pub faces: Vec<[f64; 3]>,
    /// Degrees: a number or an equation.
    pub angle: Depth,
}

/// A rib from `anvil.rib{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct RibSpec {
    pub sketch: u32,
    pub thickness: Depth,
    /// Grow the rib the other way from the sketch.
    pub flip: bool,
}

/// How `anvil.combine` joins bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombineHow {
    Add,
    Subtract,
    Common,
}

/// A combine from `anvil.combine{...}`. Bodies are named by the feature that made them.
#[derive(Clone, Debug, PartialEq)]
pub struct CombineSpec {
    pub how: CombineHow,
    /// For a subtraction: the body the others are taken from.
    pub main: Option<String>,
    pub bodies: Vec<String>,
}

/// A split from `anvil.split{...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitSpec {
    pub planes: Vec<PlanePick>,
    /// The bodies to split, by the feature that made them; every body when empty.
    pub bodies: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Depth {
    Value(f64),
    /// An equation, such as `"thickness * 2"`.
    Expr(String),
    ThroughAll,
}

/// The Lua state and what `init.lua` declared.
pub struct Engine {
    lua: Lua,
    pub config: Config,
    /// How long one command or script may run before it is stopped.
    pub time_limit: Duration,
}

fn lua_err(e: mlua::Error) -> String {
    // Keep the message and the Lua traceback's first useful line, without mlua's wrapping.
    let text = match &e {
        mlua::Error::CallbackError { cause, .. } => return lua_err((**cause).clone()),
        _ => e.to_string(),
    };
    let first = text.lines().next().unwrap_or("");
    first.strip_prefix("runtime error: ").unwrap_or(first).to_string()
}

impl Engine {
    /// Runs `source` (named `name` in messages) as `init.lua`. `dir`, if given, is searched by
    /// `require` (`dir/?.lua` and `dir/lua/?.lua`).
    pub fn load(source: &str, name: &str, dir: Option<&Path>) -> Result<Engine, String> {
        let lua = Lua::new();
        if let Some(dir) = dir {
            let d = dir.to_string_lossy().replace('\\', "/");
            let package: Table = lua.globals().get("package").map_err(lua_err)?;
            let path: String = package.get("path").map_err(lua_err)?;
            package
                .set("path", format!("{d}/?.lua;{d}/lua/?.lua;{d}/lua/?/init.lua;{path}"))
                .map_err(lua_err)?;
        }
        lua.load(PRELUDE).set_name("prelude").exec().map_err(lua_err)?;
        let mut engine = Engine { lua, config: Config::default(), time_limit: Duration::from_secs(10) };
        engine.guarded(|lua| lua.load(source).set_name(format!("@{name}")).exec())?;
        engine.config = engine.read_config()?;
        Ok(engine)
    }

    /// Loads a config file. A missing file is an empty config.
    pub fn load_file(path: &Path) -> Result<Engine, String> {
        let source = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
        };
        Engine::load(&source, &path.display().to_string(), path.parent())
    }

    /// Runs `f` with a time limit, so a runaway loop stops instead of freezing the app.
    fn guarded<R>(&self, f: impl FnOnce(&Lua) -> mlua::Result<R>) -> Result<R, String> {
        let start = Instant::now();
        let limit = self.time_limit;
        self.lua
            .set_hook(HookTriggers::new().every_nth_instruction(20_000), move |_, _| {
                if start.elapsed() > limit {
                    Err(mlua::Error::RuntimeError(format!(
                        "stopped after {} s: the script ran too long",
                        limit.as_secs_f32()
                    )))
                } else {
                    Ok(VmState::Continue)
                }
            })
            .map_err(lua_err)?;
        let r = f(&self.lua).map_err(lua_err);
        self.lua.remove_hook();
        r
    }

    fn anvil(&self) -> Result<Table, String> {
        self.lua.globals().get("anvil").map_err(|_| "init.lua replaced the `anvil` table".to_string())
    }

    fn read_config(&self) -> Result<Config, String> {
        let anvil = self.anvil()?;
        let opt: Table = anvil.get("opt").map_err(|_| "anvil.opt must be a table".to_string())?;
        let options = read_options(&opt)?;
        let theme = read_theme(&anvil.get("theme").map_err(|_| "anvil.theme must be a table".to_string())?)?;

        let leader = match anvil.get::<Value>("leader").map_err(lua_err)? {
            Value::Nil => Vec::new(),
            Value::String(s) => {
                keymap::parse_sequence(&s.to_string_lossy(), &[]).map_err(|e| format!("anvil.leader: {e}"))?
            }
            _ => return Err("anvil.leader must be a string, such as \"space\"".into()),
        };
        let mut bindings = Vec::new();
        let keys: Table = anvil.get("_keys").map_err(lua_err)?;
        for (i, entry) in keys.sequence_values::<Table>().enumerate() {
            let entry = entry.map_err(lua_err)?;
            let text: String = entry.get("keys").map_err(lua_err)?;
            let sequence = keymap::parse_sequence(&text, &leader).map_err(|e| format!("anvil.key: {e}"))?;
            let action = match entry.get::<Value>("action").map_err(lua_err)? {
                Value::String(s) => {
                    let name = s.to_string_lossy();
                    self.check_command(&format!("anvil.key(\"{text}\", \"{name}\")"), &name)?;
                    Action::Builtin(name)
                }
                _ => Action::Lua(i + 1),
            };
            let description: String = entry.get("description").map_err(lua_err)?;
            bindings.push(Binding { keys: text, sequence, action, description });
        }
        let mut commands = Vec::new();
        let list: Table = anvil.get("_commands").map_err(lua_err)?;
        for (i, entry) in list.sequence_values::<Table>().enumerate() {
            let entry = entry.map_err(lua_err)?;
            commands.push(UserCommand {
                name: entry.get("name").map_err(lua_err)?,
                description: entry.get("description").map_err(lua_err)?,
                index: i + 1,
            });
        }
        let mut buttons = Vec::new();
        let list: Table = anvil.get("_buttons").map_err(lua_err)?;
        let labels = anvil_3dmouse::devices::all_button_labels();
        for (i, entry) in list.sequence_values::<Table>().enumerate() {
            let entry = entry.map_err(lua_err)?;
            let button: String = entry.get("button").map_err(lua_err)?;
            let known = labels.iter().any(|l| l.eq_ignore_ascii_case(button.trim()))
                || anvil_3dmouse::devices::parse_button_n(&button).is_some();
            if !known {
                return Err(format!(
                    "anvil.mouse_3d_button(\"{button}\"): no 3D mouse has a button called that \
                     (buttons: {}, or \"Button 1\" to \"Button 255\")",
                    labels.join(", ")
                ));
            }
            let action = match entry.get::<Value>("action").map_err(lua_err)? {
                Value::String(s) => {
                    let name = s.to_string_lossy();
                    self.check_command(&format!("anvil.mouse_3d_button(\"{button}\", \"{name}\")"), &name)?;
                    Some(Action::Builtin(name))
                }
                Value::Boolean(false) => None,
                _ => Some(Action::Lua(i + 1)),
            };
            let description: String = entry.get("description").map_err(lua_err)?;
            buttons.push(ButtonBinding { button: button.trim().to_string(), action, description });
        }
        Ok(Config { options, theme, bindings, commands, buttons })
    }

    /// An error unless `name` is a built-in or user command.
    fn check_command(&self, call: &str, name: &str) -> Result<(), String> {
        if crate::app::BUILTIN_COMMANDS.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
            || self.has_user_command(name)?
        {
            return Ok(());
        }
        Err(format!(
            "{call}: no command is called \"{name}\" (see the command palette, Ctrl+Shift+P, for the names)"
        ))
    }

    fn has_user_command(&self, name: &str) -> Result<bool, String> {
        let list: Table = self.anvil()?.get("_commands").map_err(lua_err)?;
        for entry in list.sequence_values::<Table>() {
            let n: String = entry.map_err(lua_err)?.get("name").map_err(lua_err)?;
            if n.eq_ignore_ascii_case(name) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The user command called `name`, if any (case-insensitive).
    pub fn user_command(&self, name: &str) -> Option<&UserCommand> {
        self.config.commands.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Runs a user command.
    pub fn run_command(&self, cmd: &UserCommand, host: &mut dyn Host) -> Result<(), String> {
        let entry: Table =
            self.anvil()?.get::<Table>("_commands").and_then(|t| t.get(cmd.index)).map_err(lua_err)?;
        let f: Function = entry.get("fn").map_err(lua_err)?;
        self.with_host(host, |_| f.call::<()>(()))
    }

    /// Runs the Lua function of a key binding.
    pub fn run_binding(&self, index: usize, host: &mut dyn Host) -> Result<(), String> {
        let entry: Table = self.anvil()?.get::<Table>("_keys").and_then(|t| t.get(index)).map_err(lua_err)?;
        let f: Function = entry.get("action").map_err(lua_err)?;
        self.with_host(host, |_| f.call::<()>(()))
    }

    /// Runs the Lua function of a 3D mouse button binding.
    pub fn run_button(&self, index: usize, host: &mut dyn Host) -> Result<(), String> {
        let entry: Table =
            self.anvil()?.get::<Table>("_buttons").and_then(|t| t.get(index)).map_err(lua_err)?;
        let f: Function = entry.get("action").map_err(lua_err)?;
        self.with_host(host, |_| f.call::<()>(()))
    }

    /// Runs a script (a chunk of Lua) with the whole `anvil` API.
    pub fn run_script(&self, source: &str, name: &str, host: &mut dyn Host) -> Result<(), String> {
        self.with_host(host, |lua| lua.load(source).set_name(format!("@{name}")).exec())
    }

    /// Runs a script like [`Engine::run_script`] and returns what it gave back: the chunk's
    /// first return value as JSON, and the lines it printed (which go nowhere else).
    pub fn eval_script(
        &self,
        source: &str,
        name: &str,
        host: &mut dyn Host,
    ) -> Result<(serde_json::Value, Vec<String>), String> {
        let printed = std::rc::Rc::new(RefCell::new(Vec::<String>::new()));
        let mut value = serde_json::Value::Null;
        let globals = self.lua.globals();
        let old_print: Value = globals.get("print").map_err(lua_err)?;
        let sink = printed.clone();
        let print = self
            .lua
            .create_function(move |lua, args: mlua::MultiValue| {
                let tostring: Function = lua.globals().get("tostring")?;
                let parts =
                    args.into_iter().map(|v| tostring.call::<String>(v)).collect::<mlua::Result<Vec<_>>>()?;
                sink.borrow_mut().push(parts.join("\t"));
                Ok(())
            })
            .map_err(lua_err)?;
        globals.set("print", print).map_err(lua_err)?;
        let result = self.with_host(host, |lua| {
            let ret: Value = lua.load(source).set_name(format!("@{name}")).eval()?;
            // Functions, userdata and cyclic tables have no JSON form; say what they are.
            value = lua.from_value(ret.clone()).unwrap_or_else(|_| serde_json::json!(ret.type_name()));
            Ok(())
        });
        let _ = globals.set("print", old_print);
        result?;
        let lines = printed.borrow().clone();
        Ok((value, lines))
    }

    /// Calls `f` with the model-changing half of the API installed over `host`, then removes it.
    fn with_host(&self, host: &mut dyn Host, f: impl FnOnce(&Lua) -> mlua::Result<()>) -> Result<(), String> {
        let host = RefCell::new(host);
        let anvil = self.anvil()?;
        let names = [
            "run",
            "state",
            "new",
            "open",
            "save",
            "export",
            "var",
            "dim",
            "delete",
            "material",
            "sketch",
            "extrude",
            "revolve",
            "fillet",
            "chamfer",
            "shell",
            "mirror",
            "pattern",
            "circular_pattern",
            "hole",
            "draft",
            "rib",
            "combine",
            "split",
            "plane",
            "assembly",
            "insert",
            "mate",
            "interference",
            "flexible",
            "bom",
            "status",
        ];
        let result = self.guarded(|lua| {
            lua.scope(|scope| {
                let h = &host;
                let fail = |e: String| mlua::Error::RuntimeError(e);
                anvil.set(
                    "run",
                    scope.create_function(move |_, name: String| {
                        h.borrow_mut().run_builtin(&name).map_err(fail)
                    })?,
                )?;
                anvil
                    .set("state", scope.create_function(move |lua, ()| lua.to_value(&h.borrow().state()))?)?;
                anvil.set(
                    "new",
                    scope.create_function(move |_, opts: Option<Table>| {
                        let force = force_flag(opts.as_ref())?;
                        h.borrow_mut().new_part(force).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "open",
                    scope.create_function(move |_, (p, opts): (String, Option<Table>)| {
                        let force = force_flag(opts.as_ref())?;
                        h.borrow_mut().open(Path::new(&p), force).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "save",
                    scope.create_function(move |_, p: Option<String>| {
                        h.borrow_mut().save(p.as_deref().map(Path::new)).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "export",
                    scope.create_function(move |_, p: String| {
                        h.borrow_mut().export(Path::new(&p)).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "var",
                    scope.create_function(move |_, (name, expr): (String, Value)| {
                        let expr = match expr {
                            Value::Integer(i) => i.to_string(),
                            Value::Number(n) => n.to_string(),
                            Value::String(s) => s.to_string_lossy(),
                            _ => {
                                return Err(fail(
                                    "anvil.var(name, value): the value is a number or an equation".into(),
                                ))
                            }
                        };
                        h.borrow_mut().set_variable(&name, &expr).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "dim",
                    scope.create_function(move |_, (feature, dim, value): (Value, String, Value)| {
                        let usage = "anvil.dim(feature, dimension, value): feature is an id or a name, \
                                     value a number or an equation";
                        let text = |v: &Value| match v {
                            Value::Integer(i) => Some(i.to_string()),
                            Value::Number(n) => Some(n.to_string()),
                            Value::String(s) => Some(s.to_string_lossy()),
                            _ => None,
                        };
                        let (Some(feature), Some(value)) = (text(&feature), text(&value)) else {
                            return Err(fail(usage.into()));
                        };
                        h.borrow_mut().set_dimension(&feature, &dim, &value).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "delete",
                    scope.create_function(move |_, feature: Value| {
                        let feature = match &feature {
                            Value::Integer(i) => i.to_string(),
                            Value::String(s) => s.to_string_lossy(),
                            _ => {
                                return Err(fail("anvil.delete(feature): feature is an id or a name".into()))
                            }
                        };
                        h.borrow_mut().delete_feature(&feature).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "material",
                    scope.create_function(move |_, name: String| {
                        h.borrow_mut().set_material(&name).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "sketch",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_sketch(&t).map_err(fail)?;
                        h.borrow_mut().add_sketch(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "extrude",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_extrude(&t).map_err(fail)?;
                        h.borrow_mut().add_extrude(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "revolve",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_revolve(&t).map_err(fail)?;
                        h.borrow_mut().add_revolve(&spec).map_err(fail)
                    })?,
                )?;
                for (name, chamfer) in [("fillet", false), ("chamfer", true)] {
                    anvil.set(
                        name,
                        scope.create_function(move |_, t: Table| {
                            let spec = read_blend(&t, chamfer).map_err(fail)?;
                            h.borrow_mut().add_blend(&spec).map_err(fail)
                        })?,
                    )?;
                }
                anvil.set(
                    "shell",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_shell(&t).map_err(fail)?;
                        h.borrow_mut().add_shell(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "mirror",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_mirror(&t).map_err(fail)?;
                        h.borrow_mut().add_mirror(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "pattern",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_pattern(&t).map_err(fail)?;
                        h.borrow_mut().add_pattern(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "circular_pattern",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_circular(&t).map_err(fail)?;
                        h.borrow_mut().add_circular_pattern(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "hole",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_hole(&t).map_err(fail)?;
                        h.borrow_mut().add_hole(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "draft",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_draft(&t).map_err(fail)?;
                        h.borrow_mut().add_draft(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "rib",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_rib(&t).map_err(fail)?;
                        h.borrow_mut().add_rib(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "combine",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_combine(&t).map_err(fail)?;
                        h.borrow_mut().add_combine(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "split",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_split(&t).map_err(fail)?;
                        h.borrow_mut().add_split(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "plane",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_plane(&t).map_err(fail)?;
                        h.borrow_mut().add_plane(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "assembly",
                    scope.create_function(move |_, opts: Option<Table>| {
                        let force = force_flag(opts.as_ref())?;
                        h.borrow_mut().new_assembly(force).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "insert",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_insert(&t).map_err(fail)?;
                        h.borrow_mut().insert_component(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "mate",
                    scope.create_function(move |_, t: Table| {
                        let spec = read_mate(&t).map_err(fail)?;
                        h.borrow_mut().add_mate(&spec).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "interference",
                    scope.create_function(move |lua, t: Option<Table>| {
                        let spec = read_interference(t.as_ref()).map_err(fail)?;
                        let found = h.borrow_mut().interference(&spec).map_err(fail)?;
                        lua.to_value(&found)
                    })?,
                )?;
                anvil.set(
                    "flexible",
                    scope.create_function(move |_, t: Table| {
                        let (component, flexible) = read_flexible(&t).map_err(fail)?;
                        h.borrow_mut().set_flexible(&component, flexible).map_err(fail)
                    })?,
                )?;
                anvil.set(
                    "bom",
                    scope.create_function(move |lua, t: Option<Table>| {
                        let field = |k: &str| match &t {
                            Some(t) => t.get::<Option<String>>(k).map_err(|e| fail(lua_err(e))),
                            None => Ok(None),
                        };
                        let (view, csv) = (field("view")?, field("csv")?);
                        let rows = h
                            .borrow_mut()
                            .bom(view.as_deref().unwrap_or("top"), csv.as_deref())
                            .map_err(fail)?;
                        lua.to_value(&rows)
                    })?,
                )?;
                anvil.set(
                    "status",
                    scope.create_function(move |_, text: String| {
                        h.borrow_mut().set_status(&text);
                        Ok(())
                    })?,
                )?;
                f(lua)
            })
        });
        // Calls after the scope ends would fail anyway; make the message say why.
        for n in names {
            let _ = anvil.set(n, Value::Nil);
        }
        result
    }
}

/// `{ force = true }` in `anvil.new` and `anvil.open`.
fn force_flag(opts: Option<&Table>) -> mlua::Result<bool> {
    Ok(match opts {
        Some(t) => t.get::<Option<bool>>("force")?.unwrap_or(false),
        None => false,
    })
}

fn read_options(opt: &Table) -> Result<Options, String> {
    let mut o = Options::default();
    for pair in opt.pairs::<String, Value>() {
        let (key, value) =
            pair.map_err(|_| "anvil.opt keys are names, such as anvil.opt.theme".to_string())?;
        let bad = |what: &str| format!("anvil.opt.{key} must be {what}");
        let string = |v: &Value| match v {
            Value::String(s) => Some(s.to_string_lossy()),
            _ => None,
        };
        let number = |v: &Value| match v {
            Value::Integer(i) => Some(*i as f64),
            Value::Number(n) => Some(*n),
            _ => None,
        };
        let help = OPTIONS.iter().find(|(n, _)| *n == key).map(|(_, h)| *h);
        let Some(help) = help else {
            let known: Vec<&str> = OPTIONS.iter().map(|(n, _)| *n).collect();
            return Err(format!("unknown option anvil.opt.{key} (options: {})", known.join(", ")));
        };
        match key.as_str() {
            "theme" => {
                o.dark = Some(match string(&value).as_deref() {
                    Some("dark") => true,
                    Some("light") => false,
                    _ => return Err(bad(help)),
                })
            }
            "ui_scale" => {
                let s = number(&value).filter(|s| (0.5..=3.0).contains(s)).ok_or_else(|| bad(help))?;
                o.ui_scale = Some(s as f32);
            }
            "font" => o.font = Some(PathBuf::from(expand(&string(&value).ok_or_else(|| bad(help))?))),
            "mono_font" => {
                o.mono_font = Some(PathBuf::from(expand(&string(&value).ok_or_else(|| bad(help))?)))
            }
            "material" => o.material = Some(string(&value).ok_or_else(|| bad(help))?),
            "template" => o.template = Some(PathBuf::from(expand(&string(&value).ok_or_else(|| bad(help))?))),
            "open" => o.open = Some(expand(&string(&value).ok_or_else(|| bad(help))?)),
            "view" => {
                let v = string(&value).map(|v| v.to_ascii_lowercase()).ok_or_else(|| bad(help))?;
                if !["front", "back", "left", "right", "top", "bottom", "isometric"].contains(&v.as_str()) {
                    return Err(bad(help));
                }
                o.view = Some(v);
            }
            "edges" => match value {
                Value::Boolean(b) => o.edges = Some(b),
                _ => return Err(bad(help)),
            },
            "snap_px" => {
                o.snap_px =
                    Some(number(&value).filter(|s| (2.0..=40.0).contains(s)).ok_or_else(|| bad(help))?)
            }
            "autosave" => {
                o.autosave = Some(
                    number(&value)
                        .filter(|m| *m == 0.0 || (0.5..=60.0).contains(m))
                        .ok_or_else(|| bad(help))?,
                )
            }
            "mouse_3d" => match value {
                Value::Boolean(b) => o.mouse_3d = Some(b),
                _ => return Err(bad(help)),
            },
            "mouse_3d_speed" => {
                o.mouse_3d_speed =
                    Some(number(&value).filter(|s| (0.1..=10.0).contains(s)).ok_or_else(|| bad(help))?)
            }
            "mouse_3d_invert" => {
                let Value::Table(t) = value else { return Err(bad(help)) };
                let mut inv = [false; 6];
                for v in t.sequence_values::<Value>() {
                    let name = v.ok().as_ref().and_then(string).ok_or_else(|| bad(help))?;
                    let i = MOUSE_3D_AXES
                        .iter()
                        .position(|a| a.eq_ignore_ascii_case(name.trim()))
                        .ok_or_else(|| bad(help))?;
                    inv[i] = true;
                }
                o.mouse_3d_invert = Some(inv);
            }
            _ => unreachable!("every name in OPTIONS is handled"),
        }
    }
    Ok(o)
}

/// Expands a leading `~` to the home directory.
fn expand(p: &str) -> String {
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(rest) => match std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            Ok(home) => Path::new(&home).join(rest).to_string_lossy().into_owned(),
            Err(_) => p.to_string(),
        },
        None => p.to_string(),
    }
}

/// Parses `#rgb`, `#rrggbb` or `#rrggbbaa`.
pub fn parse_color(text: &str) -> Option<Color32> {
    let hex = text.strip_prefix('#')?;
    let digits: Vec<u8> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    match digits.len() {
        3 => Some(Color32::from_rgb(digits[0] * 17, digits[1] * 17, digits[2] * 17)),
        6 | 8 => {
            let b = |i: usize| digits[i] * 16 + digits[i + 1];
            let a = if digits.len() == 8 { b(6) } else { 255 };
            Some(Color32::from_rgba_unmultiplied(b(0), b(2), b(4), a))
        }
        _ => None,
    }
}

fn read_theme(theme: &Table) -> Result<ThemeOverrides, String> {
    let mut out = ThemeOverrides::default();
    for pair in theme.pairs::<String, Value>() {
        let (key, value) = pair.map_err(|_| "anvil.theme keys are names".to_string())?;
        match key.as_str() {
            "light" | "dark" => {
                let Value::Table(t) = value else { return Err(format!("anvil.theme.{key} must be a table")) };
                for pair in t.pairs::<String, String>() {
                    let (name, color) = pair
                        .map_err(|_| format!("anvil.theme.{key} maps colour names to \"#rrggbb\" strings"))?;
                    if !THEME_COLORS.contains(&name.as_str()) {
                        return Err(format!(
                            "unknown colour anvil.theme.{key}.{name} (colours: {})",
                            THEME_COLORS.join(", ")
                        ));
                    }
                    let c = parse_color(&color).ok_or_else(|| {
                        format!("anvil.theme.{key}.{name} = \"{color}\" is not a #rrggbb colour")
                    })?;
                    if key == "light" { &mut out.light } else { &mut out.dark }.push((name, c));
                }
            }
            name if MODEL_COLORS.contains(&name) => {
                let Value::String(s) = value else {
                    return Err(format!("anvil.theme.{name} must be \"#rrggbb\""));
                };
                let c = parse_color(&s.to_string_lossy())
                    .ok_or_else(|| format!("anvil.theme.{name} is not a #rrggbb colour"))?;
                out.model.push((name.to_string(), [c.r(), c.g(), c.b()].map(|v| v as f32 / 255.0)));
            }
            other => {
                return Err(format!(
                    "unknown anvil.theme.{other} (use anvil.theme.light.<colour>, anvil.theme.dark.<colour>, \
                     or one of {})",
                    MODEL_COLORS.join(", ")
                ))
            }
        }
    }
    // Lua tables have no order; sort so the result does not depend on hashing.
    out.light.sort_by(|a, b| a.0.cmp(&b.0));
    out.dark.sort_by(|a, b| a.0.cmp(&b.0));
    out.model.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn numbers<const N: usize>(t: &Table, what: &str) -> Result<[f64; N], String> {
    let v: Vec<f64> = t
        .sequence_values::<f64>()
        .collect::<mlua::Result<_>>()
        .map_err(|_| format!("{what}: numbers only"))?;
    v.try_into().map_err(|v: Vec<f64>| format!("{what}: {N} numbers, not {}", v.len()))
}

fn read_sketch(t: &Table) -> Result<SketchSpec, String> {
    let plane = match t.get::<Value>("plane").map_err(lua_err)? {
        Value::Nil => PlaneSpec::Front,
        Value::String(p) => match p.to_string_lossy().to_ascii_lowercase().as_str() {
            "front" => PlaneSpec::Front,
            "top" => PlaneSpec::Top,
            "right" => PlaneSpec::Right,
            other => return Err(format!("anvil.sketch: plane \"{other}\" is not front, top or right")),
        },
        Value::Table(f) => {
            let feature: u32 =
                f.get("on").map_err(|_| "anvil.sketch: plane = { on = <feature id> }".to_string())?;
            let face: Option<String> = f.get("face").map_err(lua_err)?;
            PlaneSpec::Face { feature, start: face.as_deref() == Some("start") }
        }
        _ => return Err("anvil.sketch: plane is \"front\", \"top\", \"right\" or { on = id }".into()),
    };
    let mut s = SketchSpec { plane, ..SketchSpec::default() };
    if let Some(rects) = t.get::<Option<Table>>("rects").map_err(lua_err)? {
        for r in rects.sequence_values::<Table>() {
            s.rects.push(numbers(&r.map_err(lua_err)?, "anvil.sketch rects: {x0, y0, x1, y1}")?);
        }
    }
    if let Some(circles) = t.get::<Option<Table>>("circles").map_err(lua_err)? {
        for c in circles.sequence_values::<Table>() {
            s.circles.push(numbers(&c.map_err(lua_err)?, "anvil.sketch circles: {x, y, radius}")?);
        }
    }
    if let Some(lines) = t.get::<Option<Table>>("polylines").map_err(lua_err)? {
        for l in lines.sequence_values::<Table>() {
            let mut pts = Vec::new();
            for p in l.map_err(lua_err)?.sequence_values::<Table>() {
                pts.push(numbers(&p.map_err(lua_err)?, "anvil.sketch polylines: {{x, y}, {x, y}, ...}")?);
            }
            s.polylines.push(pts);
        }
    }
    for (key, list) in [("splines", &mut s.splines), ("control_splines", &mut s.control_splines)] {
        if let Some(curves) = t.get::<Option<Table>>(key).map_err(lua_err)? {
            for c in curves.sequence_values::<Table>() {
                let mut pts = Vec::new();
                for p in c.map_err(lua_err)?.sequence_values::<Table>() {
                    let usage = format!("anvil.sketch {key}: {{{{x, y}}, {{x, y}}, ...}}");
                    pts.push(numbers(&p.map_err(lua_err)?, &usage)?);
                }
                list.push(pts);
            }
        }
    }
    if let Some(arcs) = t.get::<Option<Table>>("arcs").map_err(lua_err)? {
        for a in arcs.sequence_values::<Table>() {
            s.arcs.push(numbers(&a.map_err(lua_err)?, "anvil.sketch arcs: {x0, y0, x_on, y_on, x1, y1}")?);
        }
    }
    if let Some(list) = t.get::<Option<Table>>("ellipses").map_err(lua_err)? {
        for e in list.sequence_values::<Table>() {
            s.ellipses.push(numbers(&e.map_err(lua_err)?, "anvil.sketch ellipses: {x, y, r1, r2, angle}")?);
        }
    }
    if let Some(list) = t.get::<Option<Table>>("partial_ellipses").map_err(lua_err)? {
        for e in list.sequence_values::<Table>() {
            s.partial_ellipses.push(numbers(
                &e.map_err(lua_err)?,
                "anvil.sketch partial_ellipses: {x, y, r1, r2, angle, x_start, y_start, x_end, y_end}",
            )?);
        }
    }
    if let Some(points) = t.get::<Option<Table>>("points").map_err(lua_err)? {
        for p in points.sequence_values::<Table>() {
            s.points.push(numbers(&p.map_err(lua_err)?, "anvil.sketch points: {{x, y}, ...}")?);
        }
    }
    if let Some(texts) = t.get::<Option<Table>>("texts").map_err(lua_err)? {
        for x in texts.sequence_values::<Table>() {
            s.texts.push(read_text(&x.map_err(lua_err)?)?);
        }
    }
    if s.rects.is_empty()
        && s.circles.is_empty()
        && s.polylines.is_empty()
        && s.arcs.is_empty()
        && s.ellipses.is_empty()
        && s.partial_ellipses.is_empty()
        && s.splines.is_empty()
        && s.control_splines.is_empty()
        && s.points.is_empty()
        && s.texts.is_empty()
    {
        return Err(
            "anvil.sketch: give rects, circles, polylines, arcs, ellipses, partial_ellipses, splines, control_splines, points or texts (see docs/SCRIPTING.md)"
                .into(),
        );
    }
    Ok(s)
}

/// One of `anvil.sketch{ texts = {...} }`: `{ "words", x = 0, y = 0, height = 5, font =
/// "Source Sans 3", align = "left", angle = 0, width = 1, spacing = 1, mirror = false,
/// stroke = 0.5 }`, all but the words optional.
fn read_text(t: &Table) -> Result<([f64; 2], anvil_sketch::text::SketchText), String> {
    use anvil_sketch::text::{SketchText, TextAlign, OUTLINE_FONT};
    const USAGE: &str =
        "anvil.sketch texts: { \"words\", x = 0, y = 0, height = 5, font = \"Source Sans 3\" }";
    let words: String = t.get(1).map_err(|_| USAGE.to_string())?;
    let num = |key: &str, default: f64| -> Result<f64, String> {
        Ok(t.get::<Option<f64>>(key)
            .map_err(|_| format!("anvil.sketch texts: {key} is a number"))?
            .unwrap_or(default))
    };
    let font: Option<String> = t.get("font").map_err(|_| "anvil.sketch texts: font is a name".to_string())?;
    let height = num("height", 5.0)?;
    let mut x = SketchText::new(words, font.as_deref().unwrap_or(OUTLINE_FONT), height);
    x.angle = num("angle", 0.0)?;
    x.width = num("width", 1.0)?;
    x.spacing = num("spacing", 1.0)?;
    x.stroke = num("stroke", x.stroke)?;
    x.mirror = t
        .get::<Option<bool>>("mirror")
        .map_err(|_| "anvil.sketch texts: mirror is true or false".to_string())?
        .unwrap_or(false);
    let align: Option<String> =
        t.get("align").map_err(|_| "anvil.sketch texts: align is a name".to_string())?;
    x.align = match align.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("left") => TextAlign::Left,
        Some("center") | Some("centre") => TextAlign::Center,
        Some("right") => TextAlign::Right,
        Some(other) => {
            return Err(format!("anvil.sketch texts: align \"{other}\" is not left, center or right"))
        }
    };
    x.check().map_err(|e| format!("anvil.sketch texts: {e}"))?;
    Ok(([num("x", 0.0)?, num("y", 0.0)?], x))
}

/// A number of mm or degrees, or an equation; `what` names the call and key for errors.
fn size(t: &Table, key: &str, what: &str, default: Option<f64>) -> Result<Depth, String> {
    match t.get::<Value>(key).map_err(lua_err)? {
        Value::Integer(i) => Ok(Depth::Value(i as f64)),
        Value::Number(n) => Ok(Depth::Value(n)),
        Value::String(s) => Ok(Depth::Expr(s.to_string_lossy())),
        Value::Nil => {
            default.map(Depth::Value).ok_or_else(|| format!("{what}: {key} = <number or equation>"))
        }
        _ => Err(format!("{what}: {key} is a number or an equation")),
    }
}

/// A list of points in model coordinates: `{{x, y, z}, ...}`.
fn points3(t: &Table, key: &str, what: &str) -> Result<Vec<[f64; 3]>, String> {
    let mut out = Vec::new();
    if let Some(list) = t.get::<Option<Table>>(key).map_err(lua_err)? {
        for p in list.sequence_values::<Table>() {
            out.push(numbers(&p.map_err(lua_err)?, &format!("{what}: {key} = {{{{x, y, z}}, ...}}"))?);
        }
    }
    Ok(out)
}

fn read_revolve(t: &Table) -> Result<RevolveSpec, String> {
    let sketch: u32 = t.get("sketch").map_err(|_| "anvil.revolve: sketch = <sketch id>".to_string())?;
    let axis: Table =
        t.get("axis").map_err(|_| "anvil.revolve: axis = {x0, y0, x1, y1} in the sketch".to_string())?;
    let axis = numbers(&axis, "anvil.revolve: axis = {x0, y0, x1, y1} in the sketch")?;
    let angle = size(t, "angle", "anvil.revolve", Some(360.0))?;
    let cut = t.get::<Option<bool>>("cut").map_err(lua_err)?.unwrap_or(false);
    Ok(RevolveSpec { sketch, axis, angle, cut })
}

fn read_blend(t: &Table, chamfer: bool) -> Result<BlendSpec, String> {
    let (what, key) = if chamfer { ("anvil.chamfer", "distance") } else { ("anvil.fillet", "radius") };
    let edges = points3(t, "edges", what)?;
    if edges.is_empty() {
        return Err(format!("{what}: edges = {{{{x, y, z}}, ...}}, a point on each edge"));
    }
    Ok(BlendSpec { edges, size: size(t, key, what, None)?, chamfer })
}

/// Feature ids or names: `{3, "Boss-Extrude1"}`.
fn features(t: &Table, what: &str) -> Result<Vec<String>, String> {
    let usage = || format!("{what}: features = {{id or name, ...}}");
    let list: Table = t.get("features").map_err(|_| usage())?;
    let mut out = Vec::new();
    for v in list.sequence_values::<Value>() {
        out.push(match v.map_err(lua_err)? {
            Value::Integer(i) => i.to_string(),
            Value::String(s) => s.to_string_lossy(),
            _ => return Err(usage()),
        });
    }
    if out.is_empty() {
        return Err(usage());
    }
    Ok(out)
}

/// `"x"`, `"y"`, `"z"` or `{dx, dy, dz}`.
fn direction(v: Value, what: &str) -> Result<DirPick, String> {
    let usage = || format!("{what} is \"x\", \"y\", \"z\" or {{dx, dy, dz}}");
    match v {
        Value::String(s) => match s.to_string_lossy().to_ascii_lowercase().as_str() {
            "x" => Ok(DirPick::X),
            "y" => Ok(DirPick::Y),
            "z" => Ok(DirPick::Z),
            _ => Err(usage()),
        },
        Value::Table(t) => Ok(DirPick::Vector(numbers(&t, &usage())?)),
        _ => Err(usage()),
    }
}

fn pattern_run(t: &Table, what: &str) -> Result<PatternRun, String> {
    Ok(PatternRun {
        direction: direction(t.get("direction").map_err(lua_err)?, &format!("{what}: direction"))?,
        spacing: size(t, "spacing", what, None)?,
        count: size(t, "count", what, None)?,
    })
}

/// `"front"`, `"top"`, `"right"`, or `{x, y, z}` on a flat face.
fn plane_pick(v: Value, what: &str) -> Result<PlanePick, String> {
    match v {
        Value::String(p) => match p.to_string_lossy().to_ascii_lowercase().as_str() {
            "front" => Ok(PlanePick::Front),
            "top" => Ok(PlanePick::Top),
            "right" => Ok(PlanePick::Right),
            // Any other name is a reference plane feature's.
            _ => Ok(PlanePick::Feature(p.to_string_lossy())),
        },
        Value::Integer(i) => Ok(PlanePick::Feature(i.to_string())),
        Value::Table(p) => {
            Ok(PlanePick::Face(numbers(&p, &format!("{what}: {{x, y, z}}, a point on a flat face"))?))
        }
        _ => Err(format!(
            "{what}: a plane is \"front\", \"top\", \"right\", a plane feature's id or name, or {{x, y, z}} on a flat face"
        )),
    }
}

fn read_interference(t: Option<&Table>) -> Result<InterferenceSpec, String> {
    let what = "anvil.interference";
    let Some(t) = t else { return Ok(InterferenceSpec::default()) };
    let clearance = match t.get::<Value>("clearance").map_err(lua_err)? {
        Value::Nil => None,
        Value::Integer(i) => Some(i as f64),
        Value::Number(n) => Some(n),
        _ => return Err(format!("{what}: clearance is a number of mm")),
    };
    Ok(InterferenceSpec {
        clearance,
        touching: t.get::<Option<bool>>("touching").map_err(lua_err)?.unwrap_or(false),
        hidden: t.get::<Option<bool>>("hidden").map_err(lua_err)?.unwrap_or(false),
        components: names(t, "components", what, false)?,
        whole_subassemblies: t.get::<Option<bool>>("whole_subassemblies").map_err(lua_err)?.unwrap_or(false),
    })
}

/// `{ component = <id or name>, flexible = true | false }`; flexible defaults to true.
fn read_flexible(t: &Table) -> Result<(String, bool), String> {
    let usage = "anvil.flexible: component = <id or name>, flexible = true or false";
    let component = match t.get::<Value>("component").map_err(lua_err)? {
        Value::Integer(i) => i.to_string(),
        Value::String(s) => s.to_string_lossy(),
        _ => return Err(usage.into()),
    };
    let flexible = t.get::<Option<bool>>("flexible").map_err(|_| usage.to_string())?.unwrap_or(true);
    Ok((component, flexible))
}

fn read_mirror(t: &Table) -> Result<MirrorSpec, String> {
    let what = "anvil.mirror";
    let plane = plane_pick(t.get::<Value>("plane").map_err(lua_err)?, what)?;
    Ok(MirrorSpec { features: features(t, what)?, plane })
}

/// Ids or names under `key`, possibly missing (`required` says whether that is an error).
fn names(t: &Table, key: &str, what: &str, required: bool) -> Result<Vec<String>, String> {
    let usage = || format!("{what}: {key} = {{id or name, ...}}");
    let Some(list) = t.get::<Option<Table>>(key).map_err(lua_err)? else {
        return if required { Err(usage()) } else { Ok(Vec::new()) };
    };
    let mut out = Vec::new();
    for v in list.sequence_values::<Value>() {
        out.push(match v.map_err(lua_err)? {
            Value::Integer(i) => i.to_string(),
            Value::String(s) => s.to_string_lossy(),
            _ => return Err(usage()),
        });
    }
    Ok(out)
}

fn read_draft(t: &Table) -> Result<DraftSpec, String> {
    let what = "anvil.draft";
    let faces = points3(t, "faces", what)?;
    if faces.is_empty() {
        return Err(format!("{what}: faces = {{{{x, y, z}}, ...}}, a point on each face to draft"));
    }
    Ok(DraftSpec {
        neutral: plane_pick(t.get::<Value>("neutral").map_err(lua_err)?, &format!("{what} neutral"))?,
        faces,
        angle: size(t, "angle", what, None)?,
    })
}

fn read_rib(t: &Table) -> Result<RibSpec, String> {
    let what = "anvil.rib";
    let sketch: u32 = t.get("sketch").map_err(|_| "anvil.rib: sketch = <sketch id>".to_string())?;
    let flip = t.get::<Option<bool>>("flip").map_err(lua_err)?.unwrap_or(false);
    Ok(RibSpec { sketch, thickness: size(t, "thickness", what, None)?, flip })
}

fn read_combine(t: &Table) -> Result<CombineSpec, String> {
    let what = "anvil.combine";
    let how = match t.get::<Option<String>>("op").map_err(lua_err)?.as_deref().map(str::to_ascii_lowercase) {
        None => CombineHow::Add,
        Some(o) if o == "add" => CombineHow::Add,
        Some(o) if o == "subtract" => CombineHow::Subtract,
        Some(o) if o == "common" => CombineHow::Common,
        Some(o) => return Err(format!("{what}: op \"{o}\" is not add, subtract or common")),
    };
    let main = match t.get::<Value>("main").map_err(lua_err)? {
        Value::Nil => None,
        Value::Integer(i) => Some(i.to_string()),
        Value::String(s) => Some(s.to_string_lossy()),
        _ => return Err(format!("{what}: main is an id or a name")),
    };
    Ok(CombineSpec { how, main, bodies: names(t, "bodies", what, true)? })
}

fn read_insert(t: &Table) -> Result<InsertSpec, String> {
    let path: String = t
        .get("path")
        .map_err(|_| "anvil.insert: path = \"part.anvprt\" or \"assembly.anvasm\"".to_string())?;
    let at = match t.get::<Option<Table>>("at").map_err(lua_err)? {
        Some(a) => Some(numbers(&a, "anvil.insert: at = {x, y, z}")?),
        None => None,
    };
    let flexible = t
        .get::<Option<bool>>("flexible")
        .map_err(|_| "anvil.insert: flexible = true or false".to_string())?
        .unwrap_or(false);
    Ok(InsertSpec { path: PathBuf::from(path), at, flexible })
}

/// `{ face = {x, y, z} }` or `{ plane = "front", component = id or name }`.
fn mate_side(t: &Table, key: &str) -> Result<MateSide, String> {
    let usage = format!(
        "anvil.mate: {key} = {{ face = {{x, y, z}} }} or {{ plane = \"front\", component = <id or name> }}"
    );
    let side: Table = t.get(key).map_err(|_| usage.clone())?;
    if let Some(p) = side.get::<Option<Table>>("face").map_err(lua_err)? {
        return Ok(MateSide::Face(numbers(&p, &usage)?));
    }
    let plane = match side.get::<Value>("plane").map_err(lua_err)? {
        Value::Nil => return Err(usage),
        v => plane_pick(v, &format!("anvil.mate {key}.plane"))?,
    };
    let component = match side.get::<Value>("component").map_err(lua_err)? {
        Value::Nil => None,
        Value::Integer(i) => Some(i.to_string()),
        Value::String(s) => Some(s.to_string_lossy()),
        _ => return Err(usage),
    };
    Ok(MateSide::Plane { component, plane })
}

fn read_mate(t: &Table) -> Result<MateSpec, String> {
    let kind: String = t.get("kind").map_err(|_| "anvil.mate: kind = \"coincident\", ...".to_string())?;
    let number = |key: &str| -> Result<Option<f64>, String> {
        match t.get::<Value>(key).map_err(lua_err)? {
            Value::Nil => Ok(None),
            Value::Integer(i) => Ok(Some(i as f64)),
            Value::Number(n) => Ok(Some(n)),
            _ => Err(format!("anvil.mate: {key} is a number")),
        }
    };
    let ratio = match t.get::<Option<Table>>("ratio").map_err(lua_err)? {
        None => None,
        Some(r) => {
            let usage = "anvil.mate: ratio = { first gear's size, second gear's size }";
            let v: Vec<f64> =
                r.sequence_values::<f64>().collect::<Result<_, _>>().map_err(|_| usage.to_string())?;
            let [a, b] = v.as_slice() else { return Err(usage.into()) };
            Some([*a, *b])
        }
    };
    let optional_side = |key: &str| -> Result<Option<MateSide>, String> {
        match t.get::<Value>(key).map_err(lua_err)? {
            Value::Nil => Ok(None),
            _ => mate_side(t, key).map(Some),
        }
    };
    Ok(MateSpec {
        kind,
        a: mate_side(t, "a")?,
        b: mate_side(t, "b")?,
        a2: optional_side("a2")?,
        b2: optional_side("b2")?,
        value: number("value")?,
        min: number("min")?,
        max: number("max")?,
        ratio,
        travel: number("travel")?,
        pitch: number("pitch")?,
        flip: t.get::<Option<bool>>("flip").map_err(lua_err)?.unwrap_or(false),
        reverse: t.get::<Option<bool>>("reverse").map_err(lua_err)?.unwrap_or(false),
        align: t.get::<Option<String>>("align").map_err(lua_err)?,
    })
}

fn read_plane(t: &Table) -> Result<PlaneDef, String> {
    let what = "anvil.plane";
    Ok(PlaneDef {
        from: plane_pick(t.get::<Value>("from").map_err(lua_err)?, &format!("{what} from"))?,
        offset: size(t, "offset", what, Some(0.0))?,
        flip: t.get::<Option<bool>>("flip").map_err(lua_err)?.unwrap_or(false),
    })
}

fn read_split(t: &Table) -> Result<SplitSpec, String> {
    let what = "anvil.split";
    let list: Table =
        t.get("planes").map_err(|_| format!("{what}: planes = {{\"front\", {{x, y, z}}, ...}}"))?;
    let mut planes = Vec::new();
    for v in list.sequence_values::<Value>() {
        planes.push(plane_pick(v.map_err(lua_err)?, &format!("{what} planes"))?);
    }
    if planes.is_empty() {
        return Err(format!("{what}: give at least one plane"));
    }
    Ok(SplitSpec { planes, bodies: names(t, "bodies", what, false)? })
}

fn read_pattern(t: &Table) -> Result<PatternSpec, String> {
    let what = "anvil.pattern";
    let second = match t.get::<Option<Table>>("direction2").map_err(lua_err)? {
        Some(d2) => Some(pattern_run(&d2, "anvil.pattern direction2")?),
        None => None,
    };
    Ok(PatternSpec { features: features(t, what)?, first: pattern_run(t, what)?, second })
}

fn read_circular(t: &Table) -> Result<CircularSpec, String> {
    let what = "anvil.circular_pattern";
    let (axis, through) = match t.get::<Value>("axis").map_err(lua_err)? {
        Value::Table(a) if a.raw_len() == 6 => {
            let n: [f64; 6] = numbers(&a, "anvil.circular_pattern: axis = {x, y, z, dx, dy, dz}")?;
            (DirPick::Vector([n[3], n[4], n[5]]), [n[0], n[1], n[2]])
        }
        v => (direction(v, "anvil.circular_pattern: axis (or {x, y, z, dx, dy, dz})")?, [0.0; 3]),
    };
    Ok(CircularSpec {
        features: features(t, what)?,
        axis,
        through,
        count: size(t, "count", what, None)?,
        angle: size(t, "angle", what, Some(360.0))?,
    })
}

fn read_hole(t: &Table) -> Result<HoleSpec, String> {
    let what = "anvil.hole";
    let sketch: u32 =
        t.get("sketch").map_err(|_| "anvil.hole: sketch = <id of a sketch of points>".to_string())?;
    let depth = match t.get::<Value>("depth").map_err(lua_err)? {
        Value::Nil => Depth::ThroughAll,
        Value::String(s) if s.to_string_lossy() == "through" => Depth::ThroughAll,
        _ => size(t, "depth", what, None)?,
    };
    let pair = |k: &str, a: &str, b: &str| -> Result<Option<(Depth, Depth)>, String> {
        match t.get::<Option<Table>>(k).map_err(lua_err)? {
            Some(p) => {
                let w = format!("{what} {k}");
                Ok(Some((size(&p, a, &w, None)?, size(&p, b, &w, None)?)))
            }
            None => Ok(None),
        }
    };
    let counterbore = pair("counterbore", "diameter", "depth")?;
    let countersink = pair("countersink", "diameter", "angle")?;
    if counterbore.is_some() && countersink.is_some() {
        return Err("anvil.hole: give counterbore or countersink, not both".into());
    }
    Ok(HoleSpec { sketch, diameter: size(t, "diameter", what, None)?, depth, counterbore, countersink })
}

fn read_shell(t: &Table) -> Result<ShellSpec, String> {
    Ok(ShellSpec {
        remove: points3(t, "remove", "anvil.shell")?,
        thickness: size(t, "thickness", "anvil.shell", None)?,
    })
}

fn read_extrude(t: &Table) -> Result<ExtrudeSpec, String> {
    let sketch: u32 = t.get("sketch").map_err(|_| "anvil.extrude: sketch = <sketch id>".to_string())?;
    let depth = match t.get::<Value>("depth").map_err(lua_err)? {
        Value::Integer(i) => Depth::Value(i as f64),
        Value::Number(n) => Depth::Value(n),
        Value::String(s) if s.to_string_lossy() == "through" => Depth::ThroughAll,
        Value::String(s) => Depth::Expr(s.to_string_lossy()),
        _ => return Err("anvil.extrude: depth is a number, an equation, or \"through\"".into()),
    };
    let flag = |k: &str| t.get::<Option<bool>>(k).map(|b| b.unwrap_or(false)).map_err(lua_err);
    Ok(ExtrudeSpec {
        sketch,
        depth,
        cut: flag("cut")?,
        reverse: flag("reverse")?,
        separate: flag("separate")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_follows_platform_conventions() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        assert_eq!(
            config_path(env(&[("ANVILCAD_CONFIG", "/tmp/x.lua"), ("HOME", "/home/a")])),
            Some(PathBuf::from("/tmp/x.lua"))
        );
        if cfg!(windows) {
            assert_eq!(
                config_path(env(&[("APPDATA", r"C:\Users\a\AppData\Roaming")])),
                Some(Path::new(r"C:\Users\a\AppData\Roaming").join("AnvilCAD").join("init.lua"))
            );
        } else {
            assert_eq!(
                config_path(env(&[("HOME", "/home/a")])),
                Some(PathBuf::from("/home/a/.config/anvilcad/init.lua"))
            );
            assert_eq!(
                config_path(env(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/cfg")])),
                Some(PathBuf::from("/cfg/anvilcad/init.lua"))
            );
            assert_eq!(config_path(env(&[])), None);
        }
    }

    #[test]
    fn autosave_takes_minutes_or_zero_for_off() {
        let opt = |v: &str| {
            Engine::load(&format!("anvil.opt.autosave = {v}"), "init.lua", None)
                .map(|e| e.config.options.autosave)
        };
        assert_eq!(opt("0").ok(), Some(Some(0.0)));
        assert_eq!(opt("0.5").ok(), Some(Some(0.5)));
        assert!(opt("0.1").is_err() && opt("61").is_err() && opt("\"often\"").is_err());
    }

    #[test]
    fn reads_options_theme_keys_and_commands() {
        let e = Engine::load(
            r##"
            anvil.opt.theme = "dark"
            anvil.opt.ui_scale = 1.25
            anvil.opt.material = "6061 Alloy"
            anvil.opt.view = "Top"
            anvil.opt.edges = false
            anvil.opt.snap_px = 12
            anvil.opt.autosave = 5
            anvil.theme.dark.accent = "#112233"
            anvil.theme.light.view_top = "#fff"
            anvil.theme.body = "#ff0000"
            anvil.leader = "space"
            anvil.command("Plate", function() end, { description = "A plate" })
            anvil.key("ctrl+shift+e", "Extruded Boss/Base")
            anvil.key("<leader>p", "plate")
            anvil.key("g g", function() end, "zoom")
            "##,
            "init.lua",
            None,
        )
        .unwrap();
        let c = &e.config;
        assert_eq!(c.options.dark, Some(true));
        assert_eq!(c.options.ui_scale, Some(1.25));
        assert_eq!(c.options.material.as_deref(), Some("6061 Alloy"));
        assert_eq!(c.options.view.as_deref(), Some("top"));
        assert_eq!(c.options.edges, Some(false));
        assert_eq!(c.options.snap_px, Some(12.0));
        assert_eq!(c.options.autosave, Some(5.0));
        assert_eq!(c.theme.dark, vec![("accent".to_string(), Color32::from_rgb(0x11, 0x22, 0x33))]);
        assert_eq!(c.theme.light, vec![("view_top".to_string(), Color32::WHITE)]);
        assert_eq!(c.theme.model, vec![("body".to_string(), [1.0, 0.0, 0.0])]);
        assert_eq!(c.commands.len(), 1);
        assert_eq!(c.commands[0].description, "A plate");
        assert_eq!(c.bindings.len(), 3);
        assert_eq!(c.bindings[0].action, Action::Builtin("Extruded Boss/Base".into()));
        assert_eq!(c.bindings[1].sequence.len(), 2);
        assert_eq!(c.bindings[2].action, Action::Lua(3));
        assert_eq!(c.bindings[2].description, "zoom");
    }

    #[test]
    fn reads_3d_mouse_options_and_buttons() {
        let e = Engine::load(
            r##"
            anvil.opt.mouse_3d = false
            anvil.opt.mouse_3d_speed = 2.5
            anvil.opt.mouse_3d_invert = { "ty", "RZ" }
            anvil.mouse_3d_button("fit", "Isometric")
            anvil.mouse_3d_button("Button 12", function() end, "mine")
            anvil.mouse_3d_button("Menu", false)
            "##,
            "init.lua",
            None,
        )
        .unwrap();
        let c = &e.config;
        assert_eq!(c.options.mouse_3d, Some(false));
        assert_eq!(c.options.mouse_3d_speed, Some(2.5));
        assert_eq!(c.options.mouse_3d_invert, Some([false, true, false, false, false, true]));
        assert_eq!(c.buttons.len(), 3);
        assert_eq!(c.buttons[0].button, "fit");
        assert_eq!(c.buttons[0].action, Some(Action::Builtin("Isometric".into())));
        assert_eq!(c.buttons[1].action, Some(Action::Lua(2)));
        assert_eq!(c.buttons[1].description, "mine");
        assert_eq!(c.buttons[2].action, None);

        let err = |src: &str| Engine::load(src, "init.lua", None).err().unwrap_or_default();
        assert!(err("anvil.opt.mouse_3d_speed = 50").contains("0.1 to 10"));
        assert!(err("anvil.opt.mouse_3d_invert = { \"tw\" }").contains("\"tx\""));
        assert!(err("anvil.opt.mouse_3d_invert = \"tx\"").contains("a list"));
        assert!(
            err("anvil.mouse_3d_button(\"Fiit\", \"Top\")").contains("no 3D mouse has a button called that")
        );
        assert!(err("anvil.mouse_3d_button(\"Fit\", \"Topp\")").contains("no command is called \"Topp\""));
        assert!(err("anvil.mouse_3d_button(\"Fit\", 3)").contains("the second argument"));
    }

    #[test]
    fn mistakes_are_errors_that_say_what_to_write() {
        let err = |src: &str| Engine::load(src, "init.lua", None).err().unwrap();
        assert!(err("anvil.opt.thme = 'dark'").contains("unknown option anvil.opt.thme"));
        assert!(err("anvil.opt.theme = 'blue'").contains("\"light\" or \"dark\""));
        assert!(err("anvil.opt.ui_scale = 9").contains("0.5 to 3"));
        assert!(err("anvil.theme.dark.acent = '#fff'").contains("unknown colour anvil.theme.dark.acent"));
        assert!(err("anvil.theme.dark.accent = 'red'").contains("not a #rrggbb colour"));
        assert!(err("anvil.key('ctrl+e', 'Extrood')").contains("no command is called \"Extrood\""));
        assert!(err("anvil.key('hyper+e', 'Fillet')").contains("unknown modifier"));
        // Lua errors carry the file and line.
        assert!(err("local x = \n\n nil + 1").contains("init.lua:3"));
        assert!(err("this is not lua").contains("init.lua:1"));
    }

    #[test]
    fn a_runaway_config_is_stopped() {
        let lua = Lua::new();
        let mut e = Engine { lua, config: Config::default(), time_limit: Duration::from_millis(200) };
        e.lua.load(PRELUDE).exec().unwrap();
        let start = Instant::now();
        let r = e.guarded(|lua| lua.load("while true do end").exec());
        assert!(r.unwrap_err().contains("ran too long"));
        assert!(start.elapsed() < Duration::from_secs(5));
        e.time_limit = Duration::from_secs(10);
        assert!(e.guarded(|lua| lua.load("local n = 0 for i = 1, 1000 do n = n + i end").exec()).is_ok());
    }

    #[test]
    fn require_finds_modules_next_to_init_lua() {
        let dir = std::env::temp_dir().join(format!("anvil-require-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lua")).unwrap();
        std::fs::write(dir.join("lua").join("mykeys.lua"), "anvil.key('ctrl+shift+f', 'Fillet')").unwrap();
        std::fs::write(dir.join("init.lua"), "require('mykeys')\nanvil.opt.theme = 'dark'").unwrap();
        let e = Engine::load_file(&dir.join("init.lua")).unwrap();
        assert_eq!(e.config.bindings.len(), 1);
        assert_eq!(e.config.options.dark, Some(true));
        // A missing file is an empty config, not an error.
        assert!(Engine::load_file(&dir.join("absent.lua")).unwrap().config.bindings.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#abc"), Some(Color32::from_rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(parse_color("#102030"), Some(Color32::from_rgb(0x10, 0x20, 0x30)));
        assert_eq!(parse_color("#10203080"), Some(Color32::from_rgba_unmultiplied(0x10, 0x20, 0x30, 0x80)));
        assert_eq!(parse_color("102030"), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#gg0000"), None);
    }
}
