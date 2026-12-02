//! A Model Context Protocol server, so AI agents (Claude Code, Cursor and others) can model
//! parts with no window: `anvilcad-agent mcp`. See docs/MCP.md.
//!
//! It speaks JSON-RPC 2.0 over stdio, one message per line, and keeps one headless app
//! ([`Headless`]) open for the whole session. The tools call the same [`Host`] API that Lua
//! scripts drive (docs/SCRIPTING.md), so a tool and `anvil.*` always agree. A failing tool
//! returns a tool result with `isError`, never a crash: each call also runs inside
//! `catch_unwind`, so even a bug in the app is reported to the agent rather than ending the
//! session.

use crate::headless::Headless;
use crate::script::{
    BlendSpec, CircularSpec, CombineHow, CombineSpec, Depth, DirPick, DraftSpec, ExtrudeSpec, HoleSpec, Host,
    InsertSpec, InterferenceSpec, MateSide, MateSpec, MirrorSpec, PatternRun, PatternSpec, PlaneDef,
    PlanePick, PlaneSpec, RevolveSpec, RibSpec, ShellSpec, SketchSpec, SplitSpec,
};
use serde_json::{json, Map, Value};
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

/// The protocol revisions this server speaks, newest first. It answers `initialize` with the
/// client's revision when it is one of these, and with the newest otherwise.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
AnvilCAD models parts in millimetres. A typical session: new_part, add_sketch (rectangles \
and circles on the front, top or right plane, or on an extrusion's end face), add_extrude \
(a boss, or a cut with cut=true), then mass_properties to check the result, set_dimension \
or set_variable to change it, export (STEP, 3MF or STL) and screenshot to look at it. \
list_features shows the feature ids that sketches, extrusions and dimensions refer to. \
run_lua runs any script in AnvilCAD's Lua API for anything the other tools do not cover.";

/// One MCP session over a headless AnvilCAD.
pub struct Server {
    h: Headless,
}

impl Default for Server {
    fn default() -> Self {
        Server::new()
    }
}

impl Server {
    /// Starts on a new, empty part.
    pub fn new() -> Server {
        Server { h: Headless::new() }
    }

    /// The headless app the tools act on, for tests.
    pub fn headless(&mut self) -> &mut Headless {
        &mut self.h
    }

    /// Handles one line of input and returns the reply line, if the message needs one.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Ok(msg) => self.handle(&msg),
            Err(e) => Some(error_reply(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        reply.map(|r| r.to_string())
    }

    /// Handles one JSON-RPC message. Notifications get no reply.
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(error_reply(Value::Null, -32600, "a message is one JSON-RPC object"));
        };
        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response to something we never send, or garbage: answer requests only.
            return id.map(|id| error_reply(id, -32600, "the message has no \"method\""));
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = id else {
            // Notifications (initialized, cancelled, ...) need no answer.
            return None;
        };
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => self.call(&params),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            other => Err((-32601, format!("method \"{other}\" is not supported"))),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, message)) => error_reply(id, code, &message),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = asked.filter(|v| PROTOCOL_VERSIONS.contains(v)).unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "anvilcad", "title": "AnvilCAD", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((-32602, "tools/call needs \"name\"".to_string()))?;
        if !TOOLS.iter().any(|t| t.name == name) {
            return Err((-32602, format!("there is no tool called \"{name}\"")));
        }
        let args = match params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return Err((-32602, "\"arguments\" is an object".to_string())),
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| self.tool(name, &Args(&args))))
            .unwrap_or_else(|p| Err(format!("internal error in {name}: {}", panic_text(&p))));
        Ok(match outcome {
            Ok(Output::Json(v)) => json!({
                "content": [{ "type": "text", "text": pretty(&v) }],
                "structuredContent": v,
                "isError": false,
            }),
            Ok(Output::Image { info, png }) => json!({
                "content": [
                    { "type": "text", "text": pretty(&info) },
                    { "type": "image", "data": base64(&png), "mimeType": "image/png" },
                ],
                "structuredContent": info,
                "isError": false,
            }),
            Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
        })
    }

    /// Runs `f` against the scripting host, then lets the UI catch up so screenshots and
    /// `get_state` show the change.
    fn host<R>(&mut self, f: impl FnOnce(&mut dyn Host) -> Result<R, String>) -> Result<R, String> {
        let ctx = self.h.ctx.clone();
        let r = self.h.app.with_host(&ctx, f);
        self.h.settle();
        r
    }

    /// The body after a change, so each modelling tool shows its effect without another call.
    fn summary(&self) -> Value {
        let s = self.h.app.snapshot();
        json!({ "body": s["body"], "errors": errors(&s) })
    }

    fn tool(&mut self, name: &str, a: &Args) -> Result<Output, String> {
        let out = match name {
            "new_part" => {
                self.host(|h| h.new_part(true))?;
                if let Some(m) = a.str("material")? {
                    self.host(|h| h.set_material(m))?;
                }
                json!({ "ok": true, "features": self.h.app.feature_list()["features"] })
            }
            "open_part" => {
                let path = a.path("path")?;
                self.h.app.take_message();
                self.host(|h| h.open(&path, true))?;
                // Opening reports through the message dialog: a failure, or import notes.
                let message = self.h.app.take_message();
                self.h.settle();
                if let Some((title, text)) = &message {
                    if title.ends_with("failed") {
                        return Err(format!("{title}: {text}"));
                    }
                }
                let s = self.h.app.snapshot();
                let mut tree = self.h.app.feature_list();
                tree["path"] = s["path"].clone();
                tree["body"] = s["body"].clone();
                tree["material"] = s["material"].clone();
                tree["message"] = json!(message.map(|(_, text)| text));
                tree
            }
            "save_part" => {
                let path = match a.opt_path("path")? {
                    Some(_) => Some(a.out_path("path")?),
                    None => None,
                };
                self.host(|h| h.save(path.as_deref()))?;
                json!({ "path": self.h.app.snapshot()["path"] })
            }
            "list_features" => self.h.app.feature_list(),
            "get_state" => self.h.app.snapshot(),
            "add_sketch" => {
                let spec = sketch_spec(a)?;
                let id = self.host(|h| h.add_sketch(&spec))?;
                json!({ "sketch": id })
            }
            "add_extrude" => {
                let depth = match a.get("depth") {
                    Some(Value::Number(n)) => Depth::Value(n.as_f64().unwrap_or(f64::NAN)),
                    Some(Value::String(s)) if s.eq_ignore_ascii_case("through") => Depth::ThroughAll,
                    Some(Value::String(s)) => match s.trim().parse::<f64>() {
                        Ok(v) => Depth::Value(v),
                        Err(_) => Depth::Expr(s.clone()),
                    },
                    _ => return Err("depth is a number of mm, an equation, or \"through\"".into()),
                };
                let spec = ExtrudeSpec {
                    sketch: a.id("sketch")?,
                    depth,
                    cut: a.bool("cut")?,
                    reverse: a.bool("reverse")?,
                    separate: a.bool("separate")?,
                };
                let before = self.h.app.snapshot()["body"]["volume"].as_f64();
                let id = self.host(|h| h.add_extrude(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                let after = s["body"]["volume"].as_f64();
                if let (Some(b), Some(a)) = (before, after) {
                    if (a - b).abs() <= 1e-9 * b.abs().max(1.0) {
                        let way = if spec.reverse { "without reverse" } else { "with reverse: true" };
                        s["warning"] = json!(format!(
                            "the {} did not change the body: it may point away from it; try {way}",
                            if spec.cut { "cut" } else { "extrusion" }
                        ));
                    }
                }
                s
            }
            "add_revolve" => {
                let nums: Option<Vec<f64>> = a
                    .get("axis")
                    .and_then(Value::as_array)
                    .and_then(|r| r.iter().map(Value::as_f64).collect());
                let axis = nums
                    .and_then(|n| <[f64; 4]>::try_from(n).ok())
                    .ok_or("axis: [x0, y0, x1, y1], a line in the sketch's coordinates")?;
                let angle = match a.get("angle") {
                    None => Depth::Value(360.0),
                    Some(_) => size(a, "angle")?,
                };
                let spec = RevolveSpec { sketch: a.id("sketch")?, axis, angle, cut: a.bool("cut")? };
                let id = self.host(|h| h.add_revolve(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_fillet" | "add_chamfer" => {
                let chamfer = name == "add_chamfer";
                let key = if chamfer { "distance" } else { "radius" };
                let edges = a.number_lists::<3>("edges", "edges: [[x, y, z], ...], a point on each edge")?;
                if edges.is_empty() {
                    return Err("edges: [[x, y, z], ...], a point on each edge".into());
                }
                let spec = BlendSpec { edges, size: size(a, key)?, chamfer };
                let id = self.host(|h| h.add_blend(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_shell" => {
                let remove =
                    a.number_lists::<3>("remove", "remove: [[x, y, z], ...], a point on each face to open")?;
                let spec = ShellSpec { remove, thickness: size(a, "thickness")? };
                let id = self.host(|h| h.add_shell(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_mirror" => {
                let plane = match a.get("plane") {
                    Some(Value::String(p)) => match p.to_ascii_lowercase().as_str() {
                        "front" => PlanePick::Front,
                        "top" => PlanePick::Top,
                        "right" => PlanePick::Right,
                        other => return Err(format!("plane is front, top or right, not \"{other}\"")),
                    },
                    Some(Value::Array(r)) => {
                        let n: Option<Vec<f64>> = r.iter().map(Value::as_f64).collect();
                        PlanePick::Face(
                            n.and_then(|n| <[f64; 3]>::try_from(n).ok())
                                .ok_or("plane: [x, y, z], a point on a flat face")?,
                        )
                    }
                    _ => {
                        return Err(
                            "plane is \"front\", \"top\", \"right\" or [x, y, z] on a flat face".into()
                        )
                    }
                };
                let spec = MirrorSpec { features: feature_list(a)?, plane };
                let id = self.host(|h| h.add_mirror(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_linear_pattern" => {
                let first = PatternRun {
                    direction: dir_pick(a.get("direction"), "direction")?,
                    spacing: size(a, "spacing")?,
                    count: size(a, "count")?,
                };
                let second = match a.get("direction2") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(PatternRun {
                        direction: dir_pick(a.get("direction2"), "direction2")?,
                        spacing: size(a, "spacing2")?,
                        count: size(a, "count2")?,
                    }),
                };
                let spec = PatternSpec { features: feature_list(a)?, first, second };
                let id = self.host(|h| h.add_pattern(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_circular_pattern" => {
                let through = match a.get("through") {
                    None | Some(Value::Null) => [0.0; 3],
                    Some(v) => {
                        let n: Option<Vec<f64>> =
                            v.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
                        n.and_then(|n| <[f64; 3]>::try_from(n).ok()).ok_or("through: [x, y, z]")?
                    }
                };
                let angle = match a.get("angle") {
                    None => Depth::Value(360.0),
                    Some(_) => size(a, "angle")?,
                };
                let spec = CircularSpec {
                    features: feature_list(a)?,
                    axis: dir_pick(a.get("axis"), "axis")?,
                    through,
                    count: size(a, "count")?,
                    angle,
                };
                let id = self.host(|h| h.add_circular_pattern(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_hole" => {
                let depth = match a.get("depth") {
                    None | Some(Value::Null) => Depth::ThroughAll,
                    Some(Value::String(t)) if t.eq_ignore_ascii_case("through") => Depth::ThroughAll,
                    Some(_) => size(a, "depth")?,
                };
                let pair = |x: &str, y: &str| -> Result<Option<(Depth, Depth)>, String> {
                    match (a.get(x), a.get(y)) {
                        (None, None) => Ok(None),
                        _ => Ok(Some((size(a, x)?, size(a, y)?))),
                    }
                };
                let counterbore = pair("counterbore_diameter", "counterbore_depth")?;
                let countersink = pair("countersink_diameter", "countersink_angle")?;
                if counterbore.is_some() && countersink.is_some() {
                    return Err("give a counterbore or a countersink, not both".into());
                }
                let spec = HoleSpec {
                    sketch: a.id("sketch")?,
                    diameter: size(a, "diameter")?,
                    depth,
                    counterbore,
                    countersink,
                };
                let id = self.host(|h| h.add_hole(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "new_assembly" => {
                let force = a.bool("force")?;
                self.host(|h| h.new_assembly(force))?;
                json!({ "assembly": self.h.app.snapshot()["assembly"] })
            }
            "insert_component" => {
                let at = match a.get("at") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let n: Option<Vec<f64>> =
                            v.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
                        Some(n.and_then(|n| <[f64; 3]>::try_from(n).ok()).ok_or("at: [x, y, z]")?)
                    }
                };
                let spec = InsertSpec { path: a.path("path")?, at, flexible: a.bool("flexible")? };
                let id = self.host(|h| h.insert_component(&spec))?;
                json!({ "component": id, "assembly": self.h.app.snapshot()["assembly"] })
            }
            "set_flexible" => {
                let component = match a.get("component") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return Err("component: an id or a name such as \"arm<1>\"".into()),
                };
                let flexible = match a.get("flexible") {
                    None | Some(Value::Null) => true,
                    Some(v) => v.as_bool().ok_or("flexible is true or false")?,
                };
                self.host(|h| h.set_flexible(&component, flexible))?;
                json!({ "assembly": self.h.app.snapshot()["assembly"] })
            }
            "bill_of_materials" => {
                let view = a.str("view")?.unwrap_or("top").to_string();
                self.host(|h| h.bom(&view, None))?
            }
            "add_mate" => {
                let number = |k: &str| -> Result<Option<f64>, String> {
                    match a.get(k) {
                        None | Some(Value::Null) => Ok(None),
                        Some(v) => Ok(Some(v.as_f64().ok_or(format!("{k} is a number"))?)),
                    }
                };
                let ratio = match a.get("ratio") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let n: Option<Vec<f64>> =
                            v.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
                        Some(
                            n.and_then(|n| <[f64; 2]>::try_from(n).ok())
                                .ok_or("ratio: [first gear's size, second gear's size]")?,
                        )
                    }
                };
                let optional_side = |k: &str| match a.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(_) => mate_side(a, k).map(Some),
                };
                let spec = MateSpec {
                    kind: a.req_str("kind")?.to_string(),
                    a: mate_side(a, "a")?,
                    b: mate_side(a, "b")?,
                    a2: optional_side("a2")?,
                    b2: optional_side("b2")?,
                    value: number("value")?,
                    min: number("min")?,
                    max: number("max")?,
                    ratio,
                    travel: number("travel")?,
                    pitch: number("pitch")?,
                    flip: a.bool("flip")?,
                    reverse: a.bool("reverse")?,
                    align: a.str("align")?.map(str::to_string),
                };
                let id = self.host(|h| h.add_mate(&spec))?;
                json!({ "mate": id, "assembly": self.h.app.snapshot()["assembly"] })
            }
            "check_interference" => {
                let clearance = match a.get("clearance") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_f64().ok_or("clearance is a number of mm")?),
                };
                let spec = InterferenceSpec {
                    clearance,
                    touching: a.bool("touching")?,
                    hidden: a.bool("hidden")?,
                    components: name_list(a, "components")?,
                    whole_subassemblies: a.bool("whole_subassemblies")?,
                };
                self.host(|h| h.interference(&spec))?
            }
            "add_plane" => {
                let offset = match a.get("offset") {
                    None => Depth::Value(0.0),
                    Some(_) => size(a, "offset")?,
                };
                let spec =
                    PlaneDef { from: plane_pick(a.get("from"), "from")?, offset, flip: a.bool("flip")? };
                let id = self.host(|h| h.add_plane(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_draft" => {
                let faces =
                    a.number_lists::<3>("faces", "faces: [[x, y, z], ...], a point on each face to draft")?;
                if faces.is_empty() {
                    return Err("faces: [[x, y, z], ...], a point on each face to draft".into());
                }
                let spec = DraftSpec {
                    neutral: plane_pick(a.get("neutral"), "neutral")?,
                    faces,
                    angle: size(a, "angle")?,
                };
                let id = self.host(|h| h.add_draft(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "add_rib" => {
                let spec = RibSpec {
                    sketch: a.id("sketch")?,
                    thickness: size(a, "thickness")?,
                    flip: a.bool("flip")?,
                };
                let id = self.host(|h| h.add_rib(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "combine_bodies" => {
                let how = match a.str("op")?.map(str::to_ascii_lowercase).as_deref() {
                    None | Some("add") => CombineHow::Add,
                    Some("subtract") => CombineHow::Subtract,
                    Some("common") => CombineHow::Common,
                    Some(o) => return Err(format!("op is add, subtract or common, not \"{o}\"")),
                };
                let main = match a.get("main") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(a.number_or_text("main")?),
                };
                let bodies = name_list(a, "bodies")?;
                if bodies.is_empty() {
                    return Err("bodies: [id or name, ...], the features whose bodies to combine".into());
                }
                let spec = CombineSpec { how, main, bodies };
                let id = self.host(|h| h.add_combine(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "split_bodies" => {
                let list =
                    a.get("planes").and_then(Value::as_array).ok_or("planes: [\"front\", [x, y, z], ...]")?;
                let planes =
                    list.iter().map(|p| plane_pick(Some(p), "a plane")).collect::<Result<Vec<_>, _>>()?;
                if planes.is_empty() {
                    return Err("give at least one plane".into());
                }
                let spec = SplitSpec { planes, bodies: name_list(a, "bodies")? };
                let id = self.host(|h| h.add_split(&spec))?;
                let mut s = self.summary();
                s["feature"] = json!(id);
                s
            }
            "set_variable" => {
                let name = a.req_str("name")?;
                let value = a.number_or_text("value")?;
                self.host(|h| h.set_variable(name, &value))?;
                let mut s = self.summary();
                s["variables"] = self.h.app.feature_list()["variables"].clone();
                s
            }
            "set_dimension" => {
                let feature = a.number_or_text("feature")?;
                let dimension = a.req_str("dimension")?;
                let value = a.number_or_text("value")?;
                self.host(|h| h.set_dimension(&feature, dimension, &value))?;
                self.summary()
            }
            "delete_feature" => {
                let feature = a.number_or_text("feature")?;
                let gone = self.host(|h| h.delete_feature(&feature))?;
                let mut s = self.summary();
                s["deleted"] = json!(gone);
                s
            }
            "set_material" => {
                let name = a.req_str("name")?;
                self.host(|h| h.set_material(name))?;
                self.h.app.mass_properties().unwrap_or_else(|_| json!({ "material": name }))
            }
            "rebuild" => {
                self.host(|h| h.run_builtin("Rebuild"))?;
                self.summary()
            }
            "mass_properties" => self.h.app.mass_properties()?,
            "export" => {
                let path = a.out_path("path")?;
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if !["step", "stp", "3mf", "stl", "obj"].contains(&ext.as_str()) {
                    return Err(format!(
                        "export writes .step, .stp, .3mf, .stl or .obj files, not {}",
                        path.display()
                    ));
                }
                self.host(|h| h.export(&path))?;
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                json!({ "path": path.display().to_string(), "bytes": bytes })
            }
            "screenshot" => return self.screenshot(a),
            "run_lua" => {
                let code = a.req_str("code")?;
                let ctx = self.h.ctx.clone();
                let r = self.h.app.eval_lua(&ctx, code, "mcp");
                self.h.settle();
                let (value, printed) = r?;
                let mut s = self.summary();
                s["result"] = value;
                s["printed"] = json!(printed);
                s
            }
            "run_command" => {
                let name = a.req_str("name")?;
                self.host(|h| h.run_builtin(name))?;
                let s = self.h.app.snapshot();
                json!({ "status": s["status"], "body": s["body"], "errors": errors(&s) })
            }
            other => return Err(format!("there is no tool called \"{other}\"")),
        };
        Ok(Output::Json(out))
    }

    fn screenshot(&mut self, a: &Args) -> Result<Output, String> {
        let path = a.out_path("path")?;
        if let (Some(w), Some(h)) = (a.num("width")?, a.num("height")?) {
            self.h.command(&json!({ "cmd": "resize", "width": w, "height": h }));
        }
        if let Some(view) = a.str("view")? {
            let names = ["front", "back", "left", "right", "top", "bottom", "isometric"];
            let Some(v) = names.iter().find(|n| n.eq_ignore_ascii_case(view)) else {
                return Err(format!("view is one of {}", names.join(", ")));
            };
            let mut title = v.to_string();
            title[..1].make_ascii_uppercase();
            self.host(|h| h.run_builtin(&title))?;
        }
        if a.opt_bool("fit")?.unwrap_or(true) {
            self.host(|h| h.run_builtin("Zoom to Fit"))?;
        }
        let mut cmd = json!({ "cmd": "screenshot", "path": path.display().to_string() });
        let whole = a.str("crop")?.map(|c| c.eq_ignore_ascii_case("window")).unwrap_or(false);
        if !whole {
            cmd["region"] = self.h.app.snapshot()["viewport"].clone();
        }
        let mut r = self.h.command(&cmd);
        if r["ok"] != true {
            return Err(format!("screenshot: {}", r["error"].as_str().unwrap_or("failed")));
        }
        if let Some(o) = r.as_object_mut() {
            o.remove("ok");
        }
        if !a.opt_bool("inline")?.unwrap_or(true) {
            return Ok(Output::Json(r));
        }
        let png = std::fs::read(&path).map_err(|e| format!("could not read back {}: {e}", path.display()))?;
        Ok(Output::Image { info: r, png })
    }
}

/// Serves MCP over these streams until the input ends.
pub fn serve(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    let mut server = Server::new();
    for line in input.lines() {
        let line = line?;
        if let Some(reply) = server.handle_line(&line) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

enum Output {
    Json(Value),
    Image { info: Value, png: Vec<u8> },
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".into())
}

/// Features that failed to rebuild, by name.
fn errors(snapshot: &Value) -> Value {
    let list: Vec<_> = snapshot["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| !f["error"].is_null())
        .map(|f| json!({ "id": f["id"], "name": f["name"], "error": f["error"] }))
        .collect();
    json!(list)
}

/// A size in mm or degrees: a number, or an equation such as "wall * 2".
fn size(a: &Args, k: &str) -> Result<Depth, String> {
    match a.get(k) {
        Some(Value::Number(n)) => Ok(Depth::Value(n.as_f64().unwrap_or(f64::NAN))),
        Some(Value::String(s)) => match s.trim().parse::<f64>() {
            Ok(v) => Ok(Depth::Value(v)),
            Err(_) if !s.trim().is_empty() => Ok(Depth::Expr(s.clone())),
            Err(_) => Err(format!("{k} is a number or an equation")),
        },
        _ => Err(format!("{k} is a number or an equation")),
    }
}

/// Feature ids or names: `[3, "Boss-Extrude1"]`.
fn feature_list(a: &Args) -> Result<Vec<String>, String> {
    let usage = "features: [id or name, ...]";
    let list = a.get("features").and_then(Value::as_array).ok_or(usage)?;
    let out: Vec<String> = list
        .iter()
        .map(|v| match v {
            Value::Number(n) => Ok(n.to_string()),
            Value::String(s) => Ok(s.clone()),
            _ => Err(usage.to_string()),
        })
        .collect::<Result<_, _>>()?;
    if out.is_empty() {
        return Err(usage.into());
    }
    Ok(out)
}

/// `"x"`, `"y"`, `"z"` or `[dx, dy, dz]`.
fn dir_pick(v: Option<&Value>, what: &str) -> Result<DirPick, String> {
    let usage = || format!("{what} is \"x\", \"y\", \"z\" or [dx, dy, dz]");
    match v {
        Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
            "x" => Ok(DirPick::X),
            "y" => Ok(DirPick::Y),
            "z" => Ok(DirPick::Z),
            _ => Err(usage()),
        },
        Some(Value::Array(r)) => {
            let n: Option<Vec<f64>> = r.iter().map(Value::as_f64).collect();
            n.and_then(|n| <[f64; 3]>::try_from(n).ok()).map(DirPick::Vector).ok_or_else(usage)
        }
        _ => Err(usage()),
    }
}

/// `"front"`, `"top"`, `"right"`, or `[x, y, z]` on a flat face.
fn plane_pick(v: Option<&Value>, what: &str) -> Result<PlanePick, String> {
    match v {
        Some(Value::String(p)) => match p.to_ascii_lowercase().as_str() {
            "front" => Ok(PlanePick::Front),
            "top" => Ok(PlanePick::Top),
            "right" => Ok(PlanePick::Right),
            // Any other name is a reference plane feature's.
            _ => Ok(PlanePick::Feature(p.clone())),
        },
        Some(Value::Number(n)) => Ok(PlanePick::Feature(n.to_string())),
        Some(Value::Array(r)) => {
            let n: Option<Vec<f64>> = r.iter().map(Value::as_f64).collect();
            n.and_then(|n| <[f64; 3]>::try_from(n).ok())
                .map(PlanePick::Face)
                .ok_or_else(|| format!("{what}: [x, y, z], a point on a flat face"))
        }
        _ => Err(format!("{what} is \"front\", \"top\", \"right\", a plane feature's id or name, or [x, y, z] on a flat face")),
    }
}

/// Ids or names under `k`, or none when it is missing.
fn name_list(a: &Args, k: &str) -> Result<Vec<String>, String> {
    let Some(v) = a.get(k) else { return Ok(Vec::new()) };
    let usage = || format!("{k}: [id or name, ...]");
    v.as_array()
        .ok_or_else(usage)?
        .iter()
        .map(|v| match v {
            Value::Number(n) => Ok(n.to_string()),
            Value::String(s) => Ok(s.clone()),
            _ => Err(usage()),
        })
        .collect()
}

/// `{ "face": [x, y, z] }` or `{ "plane": "front", "component": id or name }`.
fn mate_side(a: &Args, k: &str) -> Result<MateSide, String> {
    let usage =
        format!("{k}: {{ \"face\": [x, y, z] }} or {{ \"plane\": \"front\", \"component\": <id or name> }}");
    let side = a.get(k).and_then(Value::as_object).ok_or_else(|| usage.clone())?;
    if let Some(f) = side.get("face") {
        let n: Option<Vec<f64>> = f.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
        return n.and_then(|n| <[f64; 3]>::try_from(n).ok()).map(MateSide::Face).ok_or(usage);
    }
    let plane = plane_pick(side.get("plane"), &format!("{k}.plane"))?;
    let component = match side.get("component") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err(usage),
    };
    Ok(MateSide::Plane { component, plane })
}

fn sketch_spec(a: &Args) -> Result<SketchSpec, String> {
    let plane = match (a.get("on_feature"), a.str("plane")?) {
        (Some(_), Some(_)) => return Err("give plane or on_feature, not both".into()),
        (Some(_), None) => {
            let start = match a.str("face")? {
                None | Some("end") => false,
                Some("start") => true,
                Some(f) => return Err(format!("face is \"end\" or \"start\", not \"{f}\"")),
            };
            PlaneSpec::Face { feature: a.id("on_feature")?, start }
        }
        (None, p) => match p.unwrap_or("front").to_ascii_lowercase().as_str() {
            "front" => PlaneSpec::Front,
            "top" => PlaneSpec::Top,
            "right" => PlaneSpec::Right,
            other => return Err(format!("plane is front, top or right, not \"{other}\"")),
        },
    };
    let rects = a.number_lists::<4>("rects", "rects: [[x0, y0, x1, y1], ...]")?;
    let circles = a.number_lists::<3>("circles", "circles: [[x, y, radius], ...]")?;
    let arcs = a.number_lists::<6>("arcs", "arcs: [[x0, y0, x_on, y_on, x1, y1], ...]")?;
    let point_lists = |key: &str, usage: &'static str| -> Result<Vec<Vec<[f64; 2]>>, String> {
        let Some(v) = a.get(key) else { return Ok(Vec::new()) };
        let lists = v.as_array().ok_or(usage)?;
        let lists = lists
            .iter()
            .map(|l| {
                let pts = l.as_array().ok_or(usage)?;
                pts.iter()
                    .map(|p| {
                        let n: Option<Vec<f64>> =
                            p.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
                        n.and_then(|n| <[f64; 2]>::try_from(n).ok())
                            .filter(|n| n.iter().all(|x| x.is_finite()))
                            .ok_or(usage)
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(lists)
    };
    let splines = point_lists("splines", "splines: [[[x, y], [x, y], ...], ...]")?;
    let control_splines =
        point_lists("control_splines", "control_splines: [[[x, y], [x, y], [x, y], [x, y], ...], ...]")?;
    let polylines = point_lists("polylines", "polylines: [[[x, y], [x, y], ...], ...]")?;
    let points = a.number_lists::<2>("points", "points: [[x, y], ...]")?;
    let ellipses = a.number_lists::<5>("ellipses", "ellipses: [[x, y, r1, r2, angle], ...]")?;
    let partial_ellipses = a.number_lists::<9>(
        "partial_ellipses",
        "partial_ellipses: [[x, y, r1, r2, angle, x_start, y_start, x_end, y_end], ...]",
    )?;
    if rects.is_empty()
        && circles.is_empty()
        && polylines.is_empty()
        && arcs.is_empty()
        && ellipses.is_empty()
        && partial_ellipses.is_empty()
        && splines.is_empty()
        && control_splines.is_empty()
        && points.is_empty()
    {
        return Err(
            "give rects, circles, polylines, arcs, ellipses, partial_ellipses, splines, control_splines or points".into(),
        );
    }
    Ok(SketchSpec {
        plane,
        rects,
        circles,
        polylines,
        arcs,
        ellipses,
        partial_ellipses,
        splines,
        control_splines,
        points,
        texts: Vec::new(),
    })
}

/// A tool's arguments, with readers that say what was wrong.
struct Args<'a>(&'a Map<String, Value>);

impl Args<'_> {
    fn get(&self, k: &str) -> Option<&Value> {
        self.0.get(k).filter(|v| !v.is_null())
    }

    fn str(&self, k: &str) -> Result<Option<&str>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => Err(format!("{k} is a string")),
        }
    }

    fn req_str(&self, k: &str) -> Result<&str, String> {
        self.str(k)?.ok_or_else(|| format!("{k} is required"))
    }

    fn num(&self, k: &str) -> Result<Option<f64>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v.as_f64().map(Some).ok_or_else(|| format!("{k} is a number")),
        }
    }

    fn opt_bool(&self, k: &str) -> Result<Option<bool>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v.as_bool().map(Some).ok_or_else(|| format!("{k} is true or false")),
        }
    }

    fn bool(&self, k: &str) -> Result<bool, String> {
        Ok(self.opt_bool(k)?.unwrap_or(false))
    }

    fn id(&self, k: &str) -> Result<u32, String> {
        self.get(k)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| format!("{k} is a feature id (see list_features)"))
    }

    /// A number or an equation, as text.
    fn number_or_text(&self, k: &str) -> Result<String, String> {
        match self.get(k) {
            Some(Value::Number(n)) => Ok(n.to_string()),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
            _ => Err(format!("{k} is a number or an equation")),
        }
    }

    fn opt_path(&self, k: &str) -> Result<Option<PathBuf>, String> {
        Ok(self.str(k)?.filter(|s| !s.trim().is_empty()).map(PathBuf::from))
    }

    fn path(&self, k: &str) -> Result<PathBuf, String> {
        self.opt_path(k)?.ok_or_else(|| format!("{k} is required"))
    }

    /// A file to write; its folder is created if need be.
    fn out_path(&self, k: &str) -> Result<PathBuf, String> {
        let p = self.path(k)?;
        if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        }
        Ok(p)
    }

    fn number_lists<const N: usize>(&self, k: &str, usage: &str) -> Result<Vec<[f64; N]>, String> {
        let Some(v) = self.get(k) else { return Ok(Vec::new()) };
        let rows = v.as_array().ok_or_else(|| usage.to_string())?;
        rows.iter()
            .map(|row| {
                let nums: Option<Vec<f64>> =
                    row.as_array().and_then(|r| r.iter().map(Value::as_f64).collect());
                nums.and_then(|n| <[f64; N]>::try_from(n).ok())
                    .filter(|n| n.iter().all(|x| x.is_finite()))
                    .ok_or_else(|| usage.to_string())
            })
            .collect()
    }
}

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    /// The `properties` of the input schema, as JSON text.
    properties: &'static str,
    required: &'static [&'static str],
    read_only: bool,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "new_part",
        title: "New part",
        description: "Start a new, empty part, discarding the current one. Units are millimetres.",
        properties: r#"{ "material": { "type": "string", "description": "A library material, such as \"6061 Alloy\" or \"ABS\"" } }"#,
        required: &[],
        read_only: false,
    },
    Tool {
        name: "open_part",
        title: "Open part",
        description: "Open an AnvilCAD part (.anvprt), template, STEP or SOLIDWORKS file, discarding the current part. Returns its feature tree.",
        properties: r#"{ "path": { "type": "string", "description": "The file to open" } }"#,
        required: &["path"],
        read_only: false,
    },
    Tool {
        name: "save_part",
        title: "Save part",
        description: "Save the part as .anvprt, to path or to the file it came from.",
        properties: r#"{ "path": { "type": "string", "description": "Where to save, such as part.anvprt; optional once the part has a file" } }"#,
        required: &[],
        read_only: false,
    },
    Tool {
        name: "list_features",
        title: "List features",
        description: "The feature tree: each feature's id, name, kind, rebuild error and settable dimensions (with their values), and the global variables.",
        properties: "{}",
        required: &[],
        read_only: true,
    },
    Tool {
        name: "get_state",
        title: "Get state",
        description: "Everything the app reports about itself: features, body, material, variables, configurations, status bar, open dialogs.",
        properties: "{}",
        required: &[],
        read_only: true,
    },
    Tool {
        name: "add_sketch",
        title: "Add sketch",
        description: "Add a sketch of rectangles, circles, polylines, three-point arcs, ellipses, partial ellipses and splines, and return its feature id. Lines, arcs and splines whose ends meet are joined, so a polyline whose last point repeats its first, or polylines and arcs end to end, make a closed profile. Coordinates are mm in the sketch plane. Front is the XY plane, top is XZ and right is YZ; on_feature sketches on a boss extrusion's end (or start) face instead, with the sketch's x along world X (world Y on a face normal to X) and its origin at the world origin projected onto the face. A cut's faces cannot be sketched on; use the boss's face or a plane.",
        properties: r#"{
            "plane": { "type": "string", "enum": ["front", "top", "right"], "description": "Default front" },
            "on_feature": { "type": "integer", "description": "Sketch on this extrusion's face instead of a plane" },
            "face": { "type": "string", "enum": ["end", "start"], "description": "Which face of on_feature; default end" },
            "rects": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 }, "description": "Rectangles by opposite corners: [[x0, y0, x1, y1], ...]" },
            "circles": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }, "description": "Circles: [[x, y, radius], ...]" },
            "polylines": { "type": "array", "items": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 } }, "description": "Chains of lines: [[[x, y], [x, y], ...], ...]; repeat the first point to close one" },
            "arcs": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 6, "maxItems": 6 }, "description": "Arcs through three points: [[x_start, y_start, x_on, y_on, x_end, y_end], ...]" },
            "ellipses": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 5, "maxItems": 5 }, "description": "Ellipses: [[x, y, r1, r2, angle], ...]: centre, the radius along the first axis, the radius square to it, and the first axis's angle from x in degrees" },
            "partial_ellipses": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 9, "maxItems": 9 }, "description": "Partial ellipses: [[x, y, r1, r2, angle, x_start, y_start, x_end, y_end], ...]: an ellipse as in ellipses, running counter-clockwise from the point in the direction of (x_start, y_start) from the centre to the point in the direction of (x_end, y_end)" },
            "splines": { "type": "array", "items": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }, "minItems": 2 } }, "description": "Splines through points: [[[x, y], [x, y], ...], ...]: a smooth cubic through two or more points, by chord length, with natural ends" },
            "control_splines": { "type": "array", "items": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }, "minItems": 4 } }, "description": "Control point splines: [[[x, y], [x, y], [x, y], [x, y], ...], ...]: the clamped cubic B-spline of four or more control points, through the first and last" },
            "points": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }, "description": "Free points, such as where add_hole puts holes: [[x, y], ...]" }
        }"#,
        required: &[],
        read_only: false,
    },
    Tool {
        name: "add_extrude",
        title: "Add extrusion",
        description: "Extrude a sketch into a boss, or cut with cut=true. A boss goes along the sketch plane's normal (+Z for front, +Y for top, +X for right, out of a face); a cut goes the opposite way (into a face); reverse flips either. Returns the feature id and the body after the rebuild, with a warning if the body did not change.",
        properties: r#"{
            "sketch": { "type": "integer", "description": "The sketch's feature id" },
            "depth": { "type": ["number", "string"], "description": "mm, an equation such as \"thickness * 2\", or \"through\" (through all)" },
            "cut": { "type": "boolean", "description": "Remove material instead of adding it" },
            "reverse": { "type": "boolean", "description": "Extrude the other way" },
            "separate": { "type": "boolean", "description": "A boss that stays a body of its own instead of joining the part (for add_combine)" }
        }"#,
        required: &["sketch", "depth"],
        read_only: false,
    },
    Tool {
        name: "add_revolve",
        title: "Add revolve",
        description: "Revolve a sketch about an axis in its plane, adding material (or cutting with cut=true). The axis is a line in the sketch's own coordinates: a line of the sketch there is used, or a centerline is added. The profile may touch the axis but not cross it. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "sketch": { "type": "integer", "description": "The sketch's feature id" },
            "axis": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4, "description": "[x0, y0, x1, y1] in the sketch, mm" },
            "angle": { "type": ["number", "string"], "description": "Degrees or an equation; default 360" },
            "cut": { "type": "boolean", "description": "Remove material instead of adding it" }
        }"#,
        required: &["sketch", "axis"],
        read_only: false,
    },
    Tool {
        name: "add_fillet",
        title: "Add fillet",
        description: "Round the edges through the given points (model coordinates, mm). Give one point along each edge, within 0.05 mm of it and away from its ends; get_state's body bounds help find them. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "edges": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }, "description": "A point on each edge: [[x, y, z], ...]" },
            "radius": { "type": ["number", "string"], "description": "mm or an equation" }
        }"#,
        required: &["edges", "radius"],
        read_only: false,
    },
    Tool {
        name: "add_chamfer",
        title: "Add chamfer",
        description: "Bevel the edges through the given points (model coordinates, mm) by an equal distance on both faces. Give one point along each edge, within 0.05 mm of it and away from its ends. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "edges": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }, "description": "A point on each edge: [[x, y, z], ...]" },
            "distance": { "type": ["number", "string"], "description": "mm or an equation" }
        }"#,
        required: &["edges", "distance"],
        read_only: false,
    },
    Tool {
        name: "add_shell",
        title: "Add shell",
        description: "Hollow the part to walls of the given thickness, opening the faces through the given points (model coordinates, mm; a point inside each face, within 0.05 mm of it). With no faces it makes a closed hollow. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "remove": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }, "description": "A point on each face to open: [[x, y, z], ...]" },
            "thickness": { "type": ["number", "string"], "description": "Wall thickness: mm or an equation" }
        }"#,
        required: &["thickness"],
        read_only: false,
    },
    Tool {
        name: "add_mirror",
        title: "Add mirror",
        description: "Mirror features (such as a boss, cut or hole) about a plane: a standard plane, or the flat face of the part through a point. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "features": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "The features to copy, by id or name" },
            "plane": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"front\", \"top\", \"right\" or [x, y, z], a point on a flat face" }
        }"#,
        required: &["features", "plane"],
        read_only: false,
    },
    Tool {
        name: "add_linear_pattern",
        title: "Add linear pattern",
        description: "Copy features in a row (and, with direction2, a grid). count includes the original. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "features": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "The features to copy, by id or name" },
            "direction": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"x\", \"y\", \"z\" or [dx, dy, dz]" },
            "spacing": { "type": ["number", "string"], "description": "mm between instances, or an equation" },
            "count": { "type": ["number", "string"], "description": "Instances, the original included" },
            "direction2": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"x\", \"y\", \"z\" or [dx, dy, dz]" },
            "spacing2": { "type": ["number", "string"] },
            "count2": { "type": ["number", "string"] }
        }"#,
        required: &["features", "direction", "spacing", "count"],
        read_only: false,
    },
    Tool {
        name: "add_circular_pattern",
        title: "Add circular pattern",
        description: "Copy features round an axis, spread evenly over angle (360 by default). The axis is a model axis through the origin, or a direction through the point given as through. count includes the original. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "features": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "The features to copy, by id or name" },
            "axis": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"x\", \"y\", \"z\" or [dx, dy, dz]" },
            "through": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "A point on the axis; default the origin" },
            "count": { "type": ["number", "string"], "description": "Instances, the original included" },
            "angle": { "type": ["number", "string"], "description": "Degrees the instances spread over; default 360" }
        }"#,
        required: &["features", "axis", "count"],
        read_only: false,
    },
    Tool {
        name: "add_hole",
        title: "Add hole",
        description: "Drill a hole at each free point of a sketch (add_sketch points), square to the sketch's plane and into the part. Plain, or counterbored, or countersunk. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "sketch": { "type": "integer", "description": "A sketch holding the hole positions as points" },
            "diameter": { "type": ["number", "string"], "description": "mm or an equation" },
            "depth": { "type": ["number", "string"], "description": "mm, an equation, or \"through\" (the default)" },
            "counterbore_diameter": { "type": ["number", "string"] },
            "counterbore_depth": { "type": ["number", "string"] },
            "countersink_diameter": { "type": ["number", "string"] },
            "countersink_angle": { "type": ["number", "string"], "description": "Degrees, such as 90" }
        }"#,
        required: &["sketch", "diameter"],
        read_only: false,
    },
    Tool {
        name: "new_assembly",
        title: "New assembly",
        description: "Start a new, empty assembly. Refuses if there are unsaved changes, unless force. Insert parts with insert_component and place them with add_mate; save it with save_part (.anvasm).",
        properties: r#"{
            "force": { "type": "boolean", "description": "Discard unsaved changes" }
        }"#,
        required: &[],
        read_only: false,
    },
    Tool {
        name: "insert_component",
        title: "Insert component",
        description: "Insert a saved part (.anvprt) or assembly (.anvasm, as a subassembly) into the open assembly. The first component is fixed at the assembly's origin; later ones go at `at` (assembly coordinates, mm) or beside the others. A subassembly is rigid unless flexible is true. An assembly that contains itself, or the open assembly, is refused. Returns the component id and the assembly's components (with what is inside each subassembly) and mates.",
        properties: r#"{
            "path": { "type": "string", "description": "The part or assembly file" },
            "at": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Where the file's origin goes" },
            "flexible": { "type": "boolean", "description": "For an assembly: solve its own mates here so its parts can move within them" }
        }"#,
        required: &["path"],
        read_only: false,
    },
    Tool {
        name: "set_flexible",
        title: "Make subassembly flexible or rigid",
        description: "Make a subassembly of the open assembly flexible (its own mates are solved in this assembly, so its parts can move within them and mates here can move them) or rigid (it moves as one body). Solves at once. Returns the assembly.",
        properties: r#"{
            "component": { "type": ["string", "integer"], "description": "The subassembly's id or name, such as \"arm<1>\"" },
            "flexible": { "type": "boolean", "description": "true for flexible (the default), false for rigid" }
        }"#,
        required: &["component"],
        read_only: false,
    },
    Tool {
        name: "bill_of_materials",
        title: "Bill of materials",
        description: "The open assembly's bill of materials. view top (the default) lists its own parts and subassemblies; parts lists every part at every depth with its total quantity; indented lists the top level with each subassembly's rows below it, numbered 2, 2.1, 2.2 and counted per subassembly. Each row has number, level, assembly, part_number, description, path, configuration and quantity.",
        properties: r#"{
            "view": { "type": "string", "enum": ["top", "parts", "indented"] }
        }"#,
        required: &[],
        read_only: true,
    },
    Tool {
        name: "add_mate",
        title: "Add mate",
        description: "Constrain two components: coincident, concentric, parallel, perpendicular, tangent, distance (value in mm) or angle (value in degrees); limit distance or limit angle (min and max: free to move within the range); width (b, the tab, centred between a, the groove: each side two faces given as a and a2, b and b2, or one cylinder); gear (ratio [first size, second size]: the second turns first/second times as far, the opposite way unless reverse), rack (a is the rack's straight edge or axis, b the pinion; travel mm per turn) or screw (concentric, and b advances pitch mm per turn along a, right-hand unless reverse). Gears, racks and screws relate motion from where the parts are. Each side is a component face picked by a point on it (assembly coordinates) or a standard plane. Solves at once; a mate that cannot hold with the others is refused and nothing changes. Returns the mate id and the assembly, with each component's placement and how well it is defined.",
        properties: r#"{
            "kind": { "type": "string", "enum": ["coincident", "concentric", "parallel", "perpendicular", "tangent", "distance", "angle", "limit distance", "limit angle", "width", "gear", "rack", "screw"] },
            "a": { "type": "object", "description": "{ \"face\": [x, y, z] } (a point on a component's face, in assembly coordinates) or { \"plane\": \"front\" | \"top\" | \"right\", \"component\": <id or name, or leave out for the assembly's own plane> }" },
            "b": { "type": "object", "description": "{ \"face\": [x, y, z] } (a point on a component's face, in assembly coordinates) or { \"plane\": \"front\" | \"top\" | \"right\", \"component\": <id or name, or leave out for the assembly's own plane> }" },
            "a2": { "type": "object", "description": "Width: the groove's second face, on the same component as a" },
            "b2": { "type": "object", "description": "Width: the tab's second face, on the same component as b" },
            "value": { "type": "number", "description": "For distance (mm) and angle (degrees)" },
            "min": { "type": "number", "description": "Limit distance (mm) or limit angle (degrees): the least" },
            "max": { "type": "number", "description": "Limit distance (mm) or limit angle (degrees): the most" },
            "ratio": { "type": "array", "items": { "type": "number" }, "description": "Gear: [first gear's size, second gear's size], pitch diameters or tooth counts" },
            "travel": { "type": "number", "description": "Rack: mm the rack moves per turn of the pinion (pi times its pitch diameter)" },
            "pitch": { "type": "number", "description": "Screw: mm advanced per turn" },
            "reverse": { "type": "boolean", "description": "Gear, rack, screw: the other way (a left-hand thread for a screw)" },
            "flip": { "type": "boolean", "description": "Distance and limit distance: put b on the other side of a" },
            "align": { "type": "string", "enum": ["aligned", "anti-aligned", "closest"], "description": "Which way the faces face; default closest" }
        }"#,
        required: &["kind", "a", "b"],
        read_only: false,
    },
    Tool {
        name: "check_interference",
        title: "Check interference",
        description: "Check the open assembly for components whose bodies overlap, with the exact volume of each overlap (mm^3). Optionally also report components that touch without overlapping, and pairs closer than a clearance with their minimum distance (mm) and closest points. Hidden components are left out unless hidden is true. Each pair is reported once, as overlap, touching or clearance; exact is false where a part is faceted and the value approximate. Also shows the result in the Interference panel.",
        properties: r#"{
            "clearance": { "type": "number", "description": "Also report pairs at most this far apart (mm)" },
            "touching": { "type": "boolean", "description": "Also report pairs that touch without overlapping" },
            "hidden": { "type": "boolean", "description": "Check hidden components too" },
            "components": { "type": "array", "items": { "type": ["string", "integer"] }, "description": "Only these components (ids or names such as \"bracket<1>\"): with one, the pairs involving it; with several, the pairs among them" },
            "whole_subassemblies": { "type": "boolean", "description": "Check each subassembly as one component; by default the parts inside subassemblies are checked one by one, named by their path such as \"arm<1>/link<2>\"" }
        }"#,
        required: &[],
        read_only: true,
    },
    Tool {
        name: "add_plane",
        title: "Add reference plane",
        description: "Add a reference plane parallel to another, offset along its normal (flip puts it on the other side). Sketch on it with add_sketch on_feature, or use it to mirror, draft or split. Returns the plane's feature id.",
        properties: r#"{
            "from": { "type": ["string", "integer", "array"], "items": { "type": "number" }, "description": "\"front\", \"top\", \"right\", a plane feature's id or name, or [x, y, z] on a flat face" },
            "offset": { "type": ["number", "string"], "description": "mm or an equation; default 0" },
            "flip": { "type": "boolean" }
        }"#,
        required: &["from"],
        read_only: false,
    },
    Tool {
        name: "add_draft",
        title: "Add draft",
        description: "Tilt faces (picked by a point inside each) by an angle about a neutral plane, which keeps its size, so the part releases from a mould. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "neutral": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"front\", \"top\", \"right\" or [x, y, z], a point on a flat face" },
            "faces": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }, "description": "A point on each face to draft: [[x, y, z], ...]" },
            "angle": { "type": ["number", "string"], "description": "Degrees or an equation" }
        }"#,
        required: &["neutral", "faces", "angle"],
        read_only: false,
    },
    Tool {
        name: "add_rib",
        title: "Add rib",
        description: "Grow a thin wall from a sketch's line (or chain) until it meets the part, centred on the line. flip grows it the other way from the sketch's plane. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "sketch": { "type": "integer", "description": "The rib's sketch" },
            "thickness": { "type": ["number", "string"], "description": "mm or an equation" },
            "flip": { "type": "boolean" }
        }"#,
        required: &["sketch", "thickness"],
        read_only: false,
    },
    Tool {
        name: "combine_bodies",
        title: "Combine bodies",
        description: "Join (add), subtract or intersect (common) bodies, each named by the feature that made it (add_extrude with separate=true makes one). A subtraction takes the others from main. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "op": { "type": "string", "enum": ["add", "subtract", "common"], "description": "Default add" },
            "main": { "type": ["integer", "string"], "description": "For subtract: the body to subtract from" },
            "bodies": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "The bodies, by the feature that made each" }
        }"#,
        required: &["bodies"],
        read_only: false,
    },
    Tool {
        name: "split_bodies",
        title: "Split bodies",
        description: "Cut bodies apart along planes, keeping every piece as a body of its own. bodies names them by the feature that made each; every body when left out. Returns the feature id and the body after the rebuild.",
        properties: r#"{
            "planes": { "type": "array", "items": { "type": ["string", "array"], "items": { "type": "number" }, "description": "\"front\", \"top\", \"right\" or [x, y, z], a point on a flat face" } },
            "bodies": { "type": "array", "items": { "type": ["integer", "string"] } }
        }"#,
        required: &["planes"],
        read_only: false,
    },
    Tool {
        name: "set_variable",
        title: "Set variable",
        description: "Set or add a global variable to a number or an equation; dimensions written as equations follow it. Rebuilds.",
        properties: r#"{ "name": { "type": "string" }, "value": { "type": ["number", "string"], "description": "A number or an equation such as \"width / 2\"" } }"#,
        required: &["name", "value"],
        read_only: false,
    },
    Tool {
        name: "set_dimension",
        title: "Set dimension",
        description: "Set one of a feature's dimensions (depth, angle, offset, spacing, count, radius, distance, chamfer angle, thickness: list_features shows which each has) to a number or an equation, then rebuild. If the rebuild fails, the old value is kept and the error is returned.",
        properties: r#"{
            "feature": { "type": ["integer", "string"], "description": "The feature's id or name" },
            "dimension": { "type": "string", "description": "Such as \"depth\"" },
            "value": { "type": ["number", "string"], "description": "mm (degrees for angles), or an equation" }
        }"#,
        required: &["feature", "dimension", "value"],
        read_only: false,
    },
    Tool {
        name: "delete_feature",
        title: "Delete feature",
        description: "Delete a feature, by id or name, together with the features that depend on it (such as the extrusion of a deleted sketch). Returns the ids removed and the body after the rebuild.",
        properties: r#"{ "feature": { "type": ["integer", "string"], "description": "The feature's id or name" } }"#,
        required: &["feature"],
        read_only: false,
    },
    Tool {
        name: "set_material",
        title: "Set material",
        description: "Assign a library material, so mass_properties reports mass.",
        properties: r#"{ "name": { "type": "string", "description": "Such as \"6061 Alloy\", \"Plain Carbon Steel\" or \"ABS\"" } }"#,
        required: &["name"],
        read_only: false,
    },
    Tool {
        name: "rebuild",
        title: "Rebuild",
        description: "Rebuild the part and report the body and any feature errors.",
        properties: "{}",
        required: &[],
        read_only: false,
    },
    Tool {
        name: "mass_properties",
        title: "Mass properties",
        description: "Measure the body: volume (mm^3), surface area (mm^2), centroid, bounding box and size (mm), and mass (g) and principal moments when a material is set. These come from the tessellated body, so curved faces make them slightly approximate; exact says whether STEP export can write an exact B-rep.",
        properties: "{}",
        required: &[],
        read_only: true,
    },
    Tool {
        name: "export",
        title: "Export",
        description: "Export the body by extension: .step or .stp (exact B-rep where possible), .3mf (mesh for 3D printing: millimetres, one object per body or component, material names), .stl or .obj (mesh).",
        properties: r#"{ "path": { "type": "string", "description": "Such as out/part.step" } }"#,
        required: &["path"],
        read_only: false,
    },
    Tool {
        name: "screenshot",
        title: "Screenshot",
        description: "Render the part to a PNG file and return the image. Crops to the 3D view unless crop is \"window\".",
        properties: r#"{
            "path": { "type": "string", "description": "Where to write the PNG" },
            "view": { "type": "string", "enum": ["front", "back", "left", "right", "top", "bottom", "isometric"] },
            "fit": { "type": "boolean", "description": "Zoom to fit first; default true" },
            "crop": { "type": "string", "enum": ["viewport", "window"], "description": "Default viewport" },
            "width": { "type": "number", "description": "Window width in points (with height)" },
            "height": { "type": "number", "description": "Window height in points (with width)" },
            "inline": { "type": "boolean", "description": "Return the image in the result as well as writing it; default true" }
        }"#,
        required: &["path"],
        read_only: false,
    },
    Tool {
        name: "run_lua",
        title: "Run Lua",
        description: "Run Lua with AnvilCAD's anvil API (anvil.sketch, anvil.extrude, anvil.var, anvil.dim, anvil.delete, anvil.run, anvil.state, anvil.export...; see docs/SCRIPTING.md), for anything the other tools do not cover. Returns the chunk's return value as result, the lines it printed, and the body.",
        properties: r#"{ "code": { "type": "string" } }"#,
        required: &["code"],
        read_only: false,
    },
    Tool {
        name: "run_command",
        title: "Run command",
        description: "Run a built-in command by its toolbar or menu name, such as \"Undo\", \"Redo\", \"Isometric\" or \"Zoom to Fit\".",
        properties: r#"{ "name": { "type": "string" } }"#,
        required: &["name"],
        read_only: false,
    },
];

/// The `tools/list` entries.
fn tools() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|t| {
            let properties: Value = serde_json::from_str(t.properties).unwrap_or_else(|_| json!({}));
            json!({
                "name": t.name,
                "title": t.title,
                "description": t.description,
                "inputSchema": { "type": "object", "properties": properties, "required": t.required },
                "annotations": { "readOnlyHint": t.read_only, "openWorldHint": false },
            })
        })
        .collect()
}

/// Standard base64 with padding, for image results.
fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(A[(n >> shift & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
