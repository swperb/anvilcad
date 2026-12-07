# Configuration and scripting with Lua

AnvilCAD reads a Lua file at startup, `init.lua`, in the same spirit as Neovim or WezTerm.
It sets options, recolours the interface, binds keys and adds your own commands. The same
`anvil` API runs scripts that build and change parts. Lua 5.4 is built into AnvilCAD, so
there is nothing to install, and it works the same on Linux, macOS and Windows.

[docs/examples/init.lua](examples/init.lua) is a complete example; CI loads it and runs its
commands on all three platforms, so it always matches what the app accepts.

## Where the file lives

| Platform | Path |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/anvilcad/init.lua`, by default `~/.config/anvilcad/init.lua` |
| Windows | `%APPDATA%\AnvilCAD\init.lua` |
| Any | `$ANVILCAD_CONFIG`, if set, or `anvilcad --config FILE` |

`anvilcad --no-config` starts without it. **Tools > Edit Config** creates a starter file if
there is none and shows where it is. AnvilCAD checks the file about once a second and reloads it
when it changes, so edits show up as soon as you save. If the new version has a mistake,
AnvilCAD says what and where, and keeps the previous settings until you fix it.

`require("name")` loads `name.lua` or `lua/name.lua` from the same folder, so a large
configuration can be split into modules, kept in a dotfiles repository and symlinked into place.
The whole Lua standard library is available; the file is your own code, running as you.

## Options

```lua
anvil.opt.theme = "dark"              -- "light" or "dark"
anvil.opt.ui_scale = 1.25             -- 0.5 to 3
anvil.opt.font = "~/fonts/Inter.ttf"  -- interface font (.ttf or .otf)
anvil.opt.mono_font = "~/fonts/JetBrainsMono.ttf"
anvil.opt.material = "6061 Alloy"     -- library material for new parts
anvil.opt.template = "~/parts/house.anvprtdot"  -- template new parts start from
anvil.opt.open = "sample"             -- or a path: what opens when no file is given
anvil.opt.view = "isometric"          -- front, back, left, right, top, bottom, isometric
anvil.opt.edges = true                -- Shaded with edges
anvil.opt.snap_px = 10                -- sketch snap and pick radius, 2 to 40 pixels
anvil.opt.autosave = 2                -- minutes between autosaves, 0.5 to 60; 0 turns it off
anvil.opt.mouse_3d = true             -- navigate with a 3D mouse; false leaves it alone
anvil.opt.mouse_3d_speed = 1          -- 3D mouse speed, 0.1 to 10
anvil.opt.mouse_3d_invert = { "tz" }  -- 3D mouse axes to reverse: tx ty tz rx ry rz
```

`autosave` copies unsaved work to a recovery folder, never to your own file: `%LOCALAPPDATA%\AnvilCAD\Recovery`
on Windows, `~/Library/Application Support/AnvilCAD/Recovery` on macOS and
`~/.local/share/anvilcad/recovery` (or `$XDG_DATA_HOME/anvilcad/recovery`) on Linux, or
`$ANVILCAD_RECOVERY_DIR`. A save, or closing without saving, removes the copy. If AnvilCAD
does not close normally, the next start offers Restore or Discard for each copy it finds.

A misspelled option, or a value of the wrong kind, is an error that lists the valid ones.
There is no units option yet: AnvilCAD models in millimetres throughout (the status bar's
MMGS), and a units system is future work rather than something a setting can switch.

## Theme

Each theme has its own colours, by the names the interface uses; the model's colours apply to
both themes. Colours are `#rgb`, `#rrggbb` or `#rrggbbaa`.

```lua
anvil.theme.dark.accent = "#fe8019"
anvil.theme.dark.panel = "#282828"
anvil.theme.light.view_top = "#dfe6ee"
anvil.theme.body = "#bdae93"         -- the part
anvil.theme.edge = "#1d2021"         -- model edges
```

Interface colours: `chrome`, `panel`, `inset`, `border`, `text`, `text_weak`, `hover`,
`accent`, `on_accent`, `select_fill`, `select`, `error`, `warning`, `ok`, `view_top`,
`view_bottom` (the viewport gradient) and `float_fill` (the view toolbar). Model colours:
`body`, `hover_face`, `selected_face`, `edge` and `failed_face` (faces a failed feature names,
while it is being edited).

## Keys

```lua
anvil.leader = "space"
anvil.key("<leader>e", "Extruded Boss/Base")     -- a command, by name
anvil.key("g g", "Zoom to Fit")                  -- a sequence: g, then g
anvil.key("ctrl+shift+t", "Toggle Theme")        -- a chord
anvil.key("<leader>v", function()                -- or any Lua function
  anvil.status(("Volume: %.1f"):format(anvil.state().body.volume))
end, "Show the volume")
```

- Modifiers: `cmd` (or `mod`) is Command on macOS and Ctrl elsewhere, so one binding works on
  every platform; `ctrl`, `shift` and `alt` (`opt`) are those keys everywhere.
- Keys use egui's names in any case: `a`, `F5`, `Enter`, `Escape`, `Space`, `Tab`,
  `PageDown`, `ArrowUp` (or `up`), `/`, `plus` for `+`.
- In a sequence, each key must follow within 1.5 s. A sequence that breaks hands its last key
  on, so `g` then `x` still runs a binding on `x`.
- Your bindings take priority over AnvilCAD's own shortcuts (such as Ctrl+S), and are not
  active while you type in a text field.

## 3D mouse buttons

```lua
anvil.mouse_3d_button("Fit", "Isometric")        -- a command, by name
anvil.mouse_3d_button("Button 12", function()    -- or any Lua function
  anvil.run("Section View")
end, "Section")
anvil.mouse_3d_button("Menu", false)             -- false: the button does nothing
```

Buttons go by the label printed on them (`Menu`, `Fit`, `T`, `F`, `R`, `Roll`, `1` to `12`,
`Esc`, `Ctrl`, `ISO`, `V1`, and so on), or `Left` and `Right` on two-button models; any
button can also be named `Button N`. Without a binding, Left or Menu opens the command
palette, Right or Fit zooms to fit, and `T`, `F`, `R`, `L` and `ISO` go to those views. The
button names of each model, and how the axes are named, are in
[3D_MOUSE.md](3D_MOUSE.md).

## Commands

```lua
anvil.command("Test Plate", function()
  local s = anvil.sketch{ plane = "top", rects = { { -50, -30, 50, 30 } } }
  anvil.extrude{ sketch = s, depth = 10 }
end, { description = "A 100 x 60 x 10 plate" })
```

User commands appear in the command palette and the Tools menu, and keys can bind them by
name. **Ctrl+Shift+P** (Cmd+Shift+P on macOS) opens the command palette, which finds any
built-in or user command by typing part of its name or description.

Built-in commands, by the names the toolbar and menus use: New, New Assembly, Insert
Component, Mate, Make Flexible, Make Rigid, Interference, Bill of Materials, Export Bill of Materials, New Drawing, Update Views, Change Part, Model Dimensions,
Reference Dimension, Hole Callouts, BOM Table, Auto Balloons, Detail View, Export PDF, Export DXF, Open, Save, Save As, Save as Part Template, Export, Open Sample Part, Undo, Redo, Rebuild, Delete, Extruded Boss/Base,
Revolved Boss/Base, Extruded Cut, Revolved Cut, Linear Pattern, Circular Pattern, Mirror,
Fillet, Chamfer, Shell, Hole, Sweep, Loft, Draft, Dome, Rib, Fastener Boss, Base Flange, Flange, Hem, Flat Pattern, Export Flat Pattern DXF,
Export Bend Table, Combine, Move/Copy Bodies,
Delete/Keep Bodies, Split, Scale, Plane, Axis, Point, Coordinate System, Sketch, Exit Sketch,
Convert Entities, Front, Back, Left, Right, Top, Bottom, Isometric, Normal To, Zoom to Fit,
Shaded with edges, Dark Theme, Light Theme, Toggle Theme, Features Tab, Sketch Tab, Sheet
Metal Tab, Evaluate Tab, Mass Properties, Check Design (DFM), Measure, Section View, Equations, Custom Properties,
Configuration Table, Command Palette, Run Script..., Reload Config and Edit Config. Names are
not case-sensitive. While a drawing is open, only the commands that apply to it run (New, New
Assembly, New Drawing, Open, Save, Save As, Update Views, Change Part, Model Dimensions,
Reference Dimension, Hole Callouts, BOM Table, Auto Balloons, Section View (which there cuts a
section view instead of showing the part's), Detail View, Export PDF, Export DXF, Delete (the
selected dimension, callout, balloon, or section or detail view), Open Sample
Part, Undo, Redo, Rebuild, Zoom to Fit, the theme commands, Command Palette, Run Script...,
Reload Config and Edit Config); the others say to open a part. A binding to a name that does not exist is an error when the file loads.

## The scripting API

Inside a command, a key binding's function, or a script, these drive the open part. A failing
call raises a Lua error with a message that says what was wrong; the part keeps every change
made before the error, which Undo reverses.

| Call | Does |
|---|---|
| `anvil.run(name)` | runs a built-in command |
| `anvil.state()` | the app's state as a table: `body` (`volume`, `surface_area`, `centroid`, `bounds`), `features`, `variables`, `material`, `path`, `status`, ... (the same as the headless harness's `state`) |
| `anvil.new([{ force = true }])` | starts a new part from the template and material options |
| `anvil.open(path [, { force = true }])` | opens a part, template, STEP or SOLIDWORKS file |
| `anvil.save([path])` | saves, to `path` or the part's file |
| `anvil.export(path)` | writes STEP (exact where possible), 3MF, STL or OBJ, by extension |
| `anvil.var(name, value)` | sets a global variable to a number or an equation, such as `"width / 2"` |
| `anvil.dim(feature, dimension, value)` | sets a feature's dimension (`"depth"`, `"angle"`, `"offset"`, `"spacing"`, `"count"`, `"radius"`, `"distance"`, `"chamfer angle"` or `"thickness"`) to a number or an equation, then rebuilds; `feature` is its id or name. If the rebuild fails, the old value is kept and the call raises the error |
| `anvil.delete(feature)` | deletes a feature (by id or name) and the features that depend on it, and returns their ids |
| `anvil.material(name)` | sets a library material |
| `anvil.sketch{ plane, rects, circles, polylines, arcs, ellipses, partial_ellipses, splines, control_splines, points, texts }` | adds a sketch and returns its id; `plane` is `"front"`, `"top"`, `"right"`, `{ on = plane_id }` for a reference plane, or `{ on = feature_id, face = "end" \| "start" }` for an extrusion's face; `rects` are `{x0, y0, x1, y1}` corners and `circles` are `{x, y, radius}`; `polylines` are chains of lines, `{ {x, y}, {x, y}, ... }` (repeat the first point to close one); `arcs` pass through three points, `{x_start, y_start, x_on, y_on, x_end, y_end}`. `ellipses` are `{x, y, r1, r2, angle}`: the centre, the radius along the first axis, the radius square to it, and the first axis's angle from x in degrees. `partial_ellipses` are `{x, y, r1, r2, angle, x_start, y_start, x_end, y_end}`: an ellipse as before, running counter-clockwise from the point in the direction of (`x_start`, `y_start`) from its centre to the point in the direction of (`x_end`, `y_end`). `splines` run through their points, `{ {x, y}, {x, y}, ... }` (two or more): the smooth cubic through them, by chord length, with natural ends. `control_splines` are `{ {x, y}, {x, y}, {x, y}, {x, y}, ... }` (four or more control points): the clamped cubic B-spline of them, which runs through the first and the last; four make one Bézier span. Neither may repeat a point or end where it starts. `points` are free points, `{x, y}`, such as where `anvil.hole` drills. `texts` are `{ "words", x = 0, y = 0, height = 5, font = "Source Sans 3", align = "left", angle = 0, width = 1, spacing = 1, mirror = false, stroke = 0.5 }`, all but the words optional: the text's anchor (the start of its first baseline for `"left"`, its middle for `"center"`, its end for `"right"`), its capital height, a bundled font (`"Source Sans 3"`, or `"Hershey Sans"` for single-line engraving, whose strokes are `stroke` mm wide, a tenth of the height unless given), the angle in degrees, width and spacing factors (1 is the font's own), and whether it reads mirrored; `\n` starts a new line. Text extrudes and cuts like any closed outline (see `docs/re/sketch-entities.md`, "Text"). All in the sketch's coordinates (mm). Lines, arcs, partial ellipses and splines whose ends meet are joined, so they can close a profile together |
| `anvil.extrude{ sketch, depth, cut, reverse, separate }` | extrudes a sketch and returns the feature id; `depth` is mm, an equation, or `"through"`; `separate = true` keeps a boss as a body of its own (for `anvil.combine`) |
| `anvil.revolve{ sketch, axis, angle, cut }` | revolves a sketch and returns the feature id; `axis` is a line `{x0, y0, x1, y1}` in the sketch's coordinates (a line of the sketch there is used, or a centerline is added); `angle` is degrees or an equation, 360 if left out |
| `anvil.fillet{ edges, radius }` | rounds the edges through the given points and returns the feature id; `edges` are `{ {x, y, z}, ... }` in model coordinates (mm), one point along each edge, within 0.05 mm of it and away from its ends; `radius` is mm or an equation |
| `anvil.chamfer{ edges, distance }` | bevels the edges through the given points by an equal distance; `edges` as for `anvil.fillet` |
| `anvil.shell{ remove, thickness }` | hollows the part to walls of `thickness` (mm or an equation), opening the faces through the points in `remove`, `{ {x, y, z}, ... }`, one inside each face; with no `remove` it makes a closed hollow |
| `anvil.hole{ sketch, diameter, depth, counterbore, countersink }` | drills a hole at each free point of `sketch`, square to its plane and into the part, and returns the feature id; `depth` is mm, an equation, or `"through"` (the default); `counterbore = { diameter, depth }` or `countersink = { diameter, angle }` |
| `anvil.pattern{ features, direction, spacing, count, direction2 }` | copies features in a row and returns the feature id; `features` are ids or names; `direction` is `"x"`, `"y"`, `"z"` or `{dx, dy, dz}`; `count` includes the original; `direction2 = { direction, spacing, count }` makes a grid |
| `anvil.circular_pattern{ features, axis, count, angle }` | copies features round an axis, spread evenly over `angle` (360 if left out); `axis` is `"x"`, `"y"`, `"z"` (through the origin) or `{x, y, z, dx, dy, dz}` (through a point) |
| `anvil.mirror{ features, plane }` | mirrors features about `plane`: `"front"`, `"top"`, `"right"`, or `{x, y, z}`, a point on a flat face of the part |
| `anvil.draft{ neutral, faces, angle }` | tilts the faces through the points in `faces` (`{ {x, y, z}, ... }`) by `angle` degrees about the `neutral` plane (`"front"`, `"top"`, `"right"` or `{x, y, z}` on a flat face), which keeps its size |
| `anvil.rib{ sketch, thickness, flip }` | grows a wall of `thickness` from the sketch's line until it meets the part, centred on the sketch's plane (which should pass through the part) |
| `anvil.combine{ op, main, bodies }` | adds (the default), subtracts or keeps what is common to bodies; `op` is `"add"`, `"subtract"` or `"common"`; a subtraction takes `bodies` from `main` |
| `anvil.split{ planes, bodies }` | cuts bodies apart along `planes` (each `"front"`, `"top"`, `"right"` or `{x, y, z}` on a flat face), each piece a body of its own; every body when `bodies` is left out |
| `anvil.plane{ from, offset, flip }` | adds a reference plane parallel to `from` (`"front"`, `"top"`, `"right"`, another plane's id or name, or `{x, y, z}` on a flat face), `offset` mm away along its normal (`flip` for the other side); returns its id. Sketch on it with `plane = { on = id }`, or give its id or name wherever a plane is asked for |
| `anvil.assembly([{ force = true }])` | starts a new, empty assembly (save it with `anvil.save("name.anvasm")`) |
| `anvil.insert{ path, at, flexible }` | inserts a saved part (`.anvprt`) or assembly (`.anvasm`, as a subassembly) into the open assembly and returns the component's id; the first component is fixed at the origin, later ones go at `at = {x, y, z}` or beside the others. A subassembly is rigid unless `flexible = true`. An assembly that contains itself, or the open assembly, is refused |
| `anvil.flexible{ component, flexible }` | makes a subassembly (id or name) flexible (`flexible = true`, the default: its own mates are solved in this assembly, so its parts move within them and mates here can move them) or rigid (`false`: it moves as one body) and solves |
| `anvil.bom{ view, csv }` | returns the open assembly's bill of materials, `{ view, rows }`: `view = "top"` (the default) lists its own parts and subassemblies, `"parts"` every part at every depth with its total quantity, `"indented"` the top level with each subassembly's rows below it, numbered `2.1`, `2.2` and counted per subassembly. Each row has `number`, `level`, `assembly`, `part_number`, `description`, `path`, `configuration`, `quantity` and `error` (why the file cannot be read, or `nil`); a component whose file is missing keeps its row. `csv = "bom.csv"` also writes the rows to that file as CSV (RFC 4180, UTF-8 with no byte order mark, CRLF line ends), with the columns `Item`, `Part number`, `Description`, `Configuration`, `Quantity`, `File` and `Error`, the same file Export CSV… in the Bill of Materials window writes |
| `anvil.mate{ kind, a, b, value, flip, align, ... }` | constrains two components and returns the mate's id; `kind` is `"coincident"`, `"concentric"`, `"parallel"`, `"perpendicular"`, `"tangent"`, `"distance"` (`value` mm), `"angle"` (`value` degrees), `"limit distance"` or `"limit angle"` (`min` and `max`, mm or degrees: the parts move freely within the range and stop at its ends), `"width"` (the tab `b` centred in the groove `a`: give each side's second face as `a2` and `b2`, or leave one out where that side is a cylinder), `"gear"` (`ratio = { first size, second size }`, pitch diameters or tooth counts: the second turns first ÷ second times as far, the opposite way unless `reverse = true`), `"rack"` (`a` is the rack's straight edge or axis, `b` the pinion; `travel` mm per turn, π times the pinion's pitch diameter; `reverse = true` sends the rack the other way) or `"screw"` (concentric, and `b` advances `pitch` mm along `a` per turn, a right-hand thread unless `reverse = true`). Gears, racks and screws relate motion from where the parts are, so turn gears until their teeth mesh before mating them; each side is `{ face = {x, y, z} }`, a point on a component's face in assembly coordinates (a face of a part inside a subassembly picks that part), or `{ plane = "front", component = id or name }` (no component: the assembly's own plane; a part inside a subassembly is named by its path, `"arm<1>/link<2>"`); `align` is `"aligned"`, `"anti-aligned"` or `"closest"` (the default). It solves at once: a mate that cannot hold with the others is refused and nothing changes. `anvil.state().assembly` lists components (placement, how well each is defined) and mates |
| `anvil.interference{ clearance, touching, hidden, components }` | checks the open assembly for components whose bodies overlap and returns `{ findings, pairs, skipped, summary }`. Each finding has `kind` (`"overlap"`, `"touching"` or `"clearance"`), the components `a` and `b` by name (`a_id`, `b_id` by top-level id, `a_path`, `b_path` by path of ids; a part inside a subassembly is named by its path, `"arm<1>/link<2>"`), `volume` (mm³, overlaps), `distance` (mm, touching and clearance), `points` (the two closest points) and `exact` (false where a part is faceted). `touching = true` also reports components that touch without overlapping; `clearance = 0.5` also reports pairs at most 0.5 mm apart; `hidden = true` checks hidden components too; `components = { "pcb<1>" }` checks only the pairs involving that component (with several, the pairs among them). Subassemblies are seen through, part by part; `whole_subassemblies = true` checks each as one component. The result also shows in the Interference panel |
| `anvil.status(text)` | shows text in the status bar |

Bodies are named as `anvil.state().bodies` lists them: by the feature that last changed each
body, with `[n]` when that feature left several (`"Split1[2]"`). `combine` and `split` take
those names, or a feature's id for the body it made.

`anvil.new` and `anvil.open` refuse to throw away unsaved changes unless you pass
`{ force = true }`. A script that runs for more than 10 seconds is stopped, so a mistake such as
an endless loop cannot freeze the app.

## Running scripts

- In the app: **Tools > Run Script...**.
- At launch: `anvilcad --script build.lua`.
- With no window: `anvilcad-agent --lua build.lua --screenshot out.png`, or the headless
  harness's `lua`, `config` and `command` commands ([AGENT_HARNESS.md](AGENT_HARNESS.md)).
- From an AI agent: the MCP server's `run_lua` tool ([MCP.md](MCP.md)).
  The headless harness reads no `init.lua` unless told to, so its runs are repeatable.
