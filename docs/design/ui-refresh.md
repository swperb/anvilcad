# UI refresh: a cleaner, more modern AnvilCAD

Status: proposal, not yet implemented. Written 2026-11-29.

This is the design for refining AnvilCAD's main window. It keeps the layout SOLIDWORKS users
already know and makes everything inside it cleaner, more consistent and easier to read. It
lists the decisions the maintainer made, what is wrong today, the design tokens and
components, and the order the work ships in. Each slice in "Rollout" is one pull request
that works end to end.

## Decisions

These were settled in a design interview with the maintainer. Do not reopen them without
asking.

| Question | Decision |
|---|---|
| How far to go | Refine. Keep the four zones: menus, tabbed command bar, left pane, viewport with a floating view toolbar, plus the status bar ([docs/re/user-interface.md](../re/user-interface.md)). |
| Where a feature's options go | In the left pane, replacing the tree while the feature is edited, as now. |
| How commands are reached | The tabbed command bar with an icon and a name on each button, as now, made cleaner. The command palette stays as it is. |
| Visual identity | Keep the warm greys, the iron-oxide accent and steel-blue selection. Refine them; do not replace them. |
| Font | Inter, bundled. |
| Density | Comfortable by default, with a Compact option. |
| Viewport | An interactive view cube, a richer view toolbar, a better-looking model, clearer selection feedback. |
| Motion | Subtle and fast, 100–150 ms, with a way to turn it off. |
| Icons | Keep the icons painted in code; refine them to one specification. |
| Default theme | Follow the operating system. |
| Order | Foundations first (see "Rollout"). |

## What stays the same

- **Layout and behaviour.** Nothing moves between zones. Users' habits depend on where
  things are.
- **Every label.** Command names (`Extruded Boss/Base`, `Fillet`, …), tab names, tree row
  names and window titles stay exactly as they are. The headless harness and every script
  in `docs/agent/` find widgets by label and role. A label change breaks scripts, so the
  refresh does not make any.
- **Accessibility roles.** Each custom widget keeps reporting the same role as the stock
  egui widget it stands in for (see the top of `crates/anvil-app/src/theme.rs`).
- **User overrides.** `anvil.theme.light.*`, `anvil.theme.dark.*` and the model colours keep
  working. New palette entries become overridable the same way.

## What is wrong today

Found by reading `crates/anvil-app/src/theme.rs`, `app.rs`, `app/*.rs` and `sketcher.rs`
at commit `2db8e1b`, and by looking at `docs/screenshot.png`. The harness could
not take fresh screenshots in the environment this was written in (no GPU and no software
Vulkan driver), so the first slice starts by capturing a full before set; see "Checking
each slice".

1. **Colours outside the theme.** 41 `Color32::from_rgb` literals in `app.rs` (19),
   `sketcher.rs` (21) and `app/drawing.rs` (1) ignore the palette and the user's overrides.
   They look the same in light and dark, so some fail in dark mode:

   | Where | Colour | Contrast on the dark panel |
   |---|---|---|
   | Equation errors, over-defining dimension (`app.rs` 2029, 2057, 2823, 3931) | `#c81e1e` | 2.68 : 1 |
   | Check Design "note" severity (`app.rs` 4102) | `#5a5a64` | 2.26 : 1 |

   The others are the triad's axis colours, picked-edge highlights, plane fills, sketch
   colours in the viewport and Check Design's severities. Each needs a named role.

2. **Contrast just short of WCAG AA in the light theme.** `warning` on `panel` is 4.07 : 1
   and `ok` on `panel` 4.03 : 1, under the 4.5 : 1 that small text needs. Everything else
   in the palette passes (`text_weak` 5.2–6.3 : 1, `accent` 5.1–5.6 : 1).

3. **No type scale.** Text sizes are set ad hoc: `.size()` is called with 11, 11.5, 12,
   12.5, 15 and 16 points in the app code, next to the five `TextStyle` sizes in
   `theme::apply` (11, 13.5, 13.5, 17, 12.5), and `command_group` captions use 9.5. Seven
   sizes within six points read as inconsistency, not hierarchy.

4. **No weight hierarchy.** egui's default font is Ubuntu Light, so `.strong()` only
   brightens the colour. Titles, labels and values all have the same weight.

5. **Stock widgets next to custom ones.** 73 calls to stock `ui.button(...)` sit beside
   the custom `primary_button` and `secondary_button`. The plane picker's Front, Top and
   Right, Make Reference in the over-define prompt and the configuration manager's buttons
   use stock buttons, which are a different height from the OK/Cancel pair.

6. **Spacing not on a grid.** Margins of 3, 4, 6, 8, 10, 12 and 14 points and row heights
   of 24, 28, 30, 36, 54 and 62 points have no shared rhythm.

7. **A static triad.** The axis triad (`app.rs` 3226) shows orientation but cannot be
   clicked. Changing the view takes the view toolbar or a shortcut.

8. **Flat lighting.** `fs_shaded` in `render.rs` uses one directional light with a fixed
   0.38 ambient term. Faces turned away from the light all go the same flat grey, so the
   undersides and inside corners of a part lose their shape.

9. **Hover and selection feedback is thin.** The status bar is the only place that names
   what is selected, and it shares that space with the rebuild status.

## Foundations

### Colour

The palette in `theme::Palette` stays and keeps its names. These are the changes:

- **Adjusted.** In the light theme, `warning` darkens to `#9a5c00` and `ok` to `#277a4c`, so
  both reach 4.5 : 1 on `panel` and `chrome`. Hues do not change.
- **Added roles**, each with a light and a dark value, overridable under the same name:

  | Role | Used for |
  |---|---|
  | `surface_raised` | Floating cards: view toolbar, view cube, selection chip, tooltips. Replaces `float_fill`, which stays as an alias so `init.lua` files keep working. |
  | `text_disabled` | Disabled commands and fields, instead of fading `text_weak`. |
  | `focus` | The keyboard focus ring. Steel blue, distinct from the selection fill. |
  | `info` | Notes in Check Design and any neutral message. Replaces `#5a5a64`. |
  | `axis_x`, `axis_y`, `axis_z` | The triad, the view cube and sketch axes. One set per theme, tuned for each background. |
  | `pick`, `pick_hover` | Edges and faces picked for a fillet, chamfer, shell, draft or dome, and the one under the cursor. Replace `#ff7800` and `#ffc828`. |
  | `plane_fill`, `plane_edge` | Reference planes in the viewport. |
  | `sketch_under`, `sketch_full`, `sketch_over`, `sketch_construction` | Sketch geometry by its solve state. The panel's status dot uses the same colours. |

- **No literals.** After slice 1, the only `Color32::from_rgb` calls left in `anvil-app` are
  inside `Palette::light()`, `Palette::dark()` and `render.rs`'s model defaults. A unit test
  greps the sources to keep it so.
- **Contrast is tested.** A unit test checks every text role against the surfaces it sits on
  at 4.5 : 1, and `focus`, `select` and `border` against their surfaces at 3 : 1, in both
  themes. It runs on the built-in palettes, not on user overrides.

### Typography

Inter replaces Ubuntu Light as the proportional font. Hack stays as the monospace font.

**The font has to be prepared.** egui 0.31 draws text with `ab_glyph`, which reads kerning
only from the legacy `kern` table and applies no OpenType features (checked in
`owned_ttf_parser` 0.25.1, `preparse.rs`). Inter keeps its kerning in `GPOS` and its
tabular figures behind the `tnum` feature. Bundled unchanged, it would render unkerned with
proportional digits, so dimension values would not line up. The build therefore:

1. Takes the static Regular, Medium and SemiBold instances from an Inter 4.x release.
2. Freezes `tnum` and the chosen disambiguation alternates for `l`, `I` and zero (see
   "Open questions") into the default glyphs with `pyftfeatfreeze`.
3. Writes a legacy `kern` table from the `GPOS` pair kerning with fontTools.
4. Subsets to Latin, Latin Extended-A, Greek, Cyrillic and the symbols CAD needs
   (`⌀ ± ° × ≤ ≥ √ µ ∠ ⌖`), to keep each file small.
5. Renames the family (for example "Anvil Inter") so it cannot be confused with upstream.

The script that does this goes in `scripts/fonts/`, and its output goes in
`crates/anvil-app/assets/fonts/` together with Inter's `LICENSE.txt` (SIL OFL 1.1). The
script is checked in so anyone can rebuild the fonts from upstream; the build does not run
it. Ubuntu Light stays loaded after Inter as a fallback for glyphs the subset leaves out.

Each weight is its own egui family (`FontFamily::Name("Inter Medium")`), since egui picks
fonts by family, not by weight. `theme.rs` gets helpers so call sites never name a font:

| Token | Size / line height (pt) | Weight | Used for |
|---|---|---|---|
| `caption` | 11 / 14 | Medium, +2 % tracking, upper case | Command group captions, section labels |
| `small` | 12 / 16 | Regular | Status bar, tooltips, secondary lines, command labels |
| `body` | 13 / 18 | Regular | Tree rows, fields, menus, dialogs |
| `label` | 13 / 18 | Medium | Buttons, tabs, field labels |
| `title` | 15 / 20 | SemiBold | Panel titles, part name at the top of the tree |
| `heading` | 18 / 24 | SemiBold | Window and dialog headings |
| `mono` | 12 / 16 | Hack | Error details, scripts |

Every `.size(…)` call in the app moves to one of these tokens. Numbers in fields and the
status bar are tabular, which the prepared font gives everywhere.

### Spacing, size and shape

All spacing is on a 4-point grid: 4, 8, 12, 16, 24, 32. Radii are 4 (chips, small
controls), 6 (buttons, fields, rows), 8 (menus, cards) and 12 (windows).

Two densities set the sizes that change:

| Size | Comfortable (default) | Compact |
|---|---|---|
| Tree and list row | 28 | 22 |
| Command button (icon + label) | 56 tall, icon 24 | 44 tall, icon 20 |
| Field and button height | 28 | 24 |
| Left pane padding | 12 | 8 |
| Body text | 13 | 12.5 |
| Item spacing | 8 × 6 | 6 × 4 |

Compact is chosen with `anvil.opt.density = "compact"` (or `"comfortable"`), a
**Compact Density** checkbox in the View menu, and a `Toggle Density` command added to
`BUILTIN_COMMANDS` and the list in [SCRIPTING.md](../SCRIPTING.md). The harness keeps
Comfortable unless told otherwise, so existing scripts keep their coordinates.

### Elevation

Three levels, each a fill plus a shadow, replacing the shadows set ad hoc today:

| Level | Fill | Shadow (light / dark alpha) | Used for |
|---|---|---|---|
| 0 | `chrome`, `panel` | none | Bars and the left pane |
| 1 | `surface_raised` | 0 2 6, 16 / 60 | View toolbar, view cube, selection chip |
| 2 | `panel` | 0 8 28, 36 / 110 | Windows, menus, the command palette |

### Motion

| Token | Duration | Used for |
|---|---|---|
| `fast` | 100 ms | Hover fills, pressed states, checkbox and toggle changes |
| `base` | 150 ms | Tab underline sliding, panel content cross-fading, tooltips |
| `camera` | 250 ms, ease-out | Moving the camera to a standard view or a view-cube face |

All easing is ease-out. Nothing waits on an animation: a click acts at once, and the
animation only shows the change. **Reduce Motion** (View menu, `anvil.opt.reduce_motion`)
sets every duration to zero, eframe 0.31 does not report the operating system's
reduced-motion setting, so this is a setting for now. The headless harness steps virtual time, so
animations stay repeatable; `wait` and `frames` already let a script let them finish.

### Theme

The theme option becomes `"system"`, `"light"` or `"dark"`, and new installs use
`"system"`. The View menu shows Theme ▸ System / Light / Dark. "System" follows egui's
`Context::system_theme()` and changes live when the OS does. Existing `init.lua` files that
say `"light"` or `"dark"` keep their choice. The harness has no system theme and keeps
starting light, as now.

## Components

Each component lives in `theme.rs` and is used everywhere it applies.

- **Command bar.** It keeps its tabs, groups, captions and responsive modes (Full, Tight,
  Icons). Button labels use `small` in `text` (not `text_weak`). The hover fill fades in;
  the pressed state uses `select_fill`. Group captions use `caption` and sit 4 pt under the
  labels. Group rules become 1 pt `border` at 60 % height. The tab underline slides between
  tabs (`base`).
- **Command groups.** The Features tab's MODIFY group holds 14 of the tab's 25 commands
  (Fillet through Rib, then the five body tools), so it reads as one long row. Proposed
  regrouping, keeping every button's label and the order within each group: BODY
  (the four boss and cut commands, Sweep, Loft), PATTERN, MODIFY (Fillet, Chamfer, Shell,
  Hole, Draft, Dome, Rib), BODIES (Combine, Move/Copy Bodies, Delete/Keep Bodies, Split,
  Scale), REFERENCE. Captions are painted, not widgets, so harness scripts are unaffected.
  This moves buttons, so it needs the maintainer's agreement (see "Open questions").
- **Left pane.** The part name uses `title`. Section labels such as HISTORY use `caption`.
  Rows use the density's height with a 16 pt icon, a 12 pt gap and `body` text. The selected
  row keeps its steel-blue fill and 3 pt bar. A failing feature keeps its red dot and gains
  a tooltip with its cause. Suppressed and rolled-back rows keep the italic and the weak
  colour, now `text_disabled`.
- **Property panel.** A header with the feature's icon, its name in `title` and the
  OK ✓ and Cancel ✕ buttons on the same line, so they never scroll out of sight; the
  primary and secondary buttons stay at the bottom too, for users who look there. Options
  sit in collapsible sections with `caption` headers. Field labels keep their text,
  units included (`Radius (mm)`), and sit in one column of fixed width so every field
  starts at the same x. Numeric fields are right-aligned so the digits line up. An
  expression's value (`= 12.5`) and the error marker stay beside the field, the marker in
  `error` instead of today's fixed red. Every button in the pane is a themed button, not a
  stock one.
- **Fields.** 28 pt (24 compact), `inset` fill, `border` outline that turns to `focus` with
  a 2 pt ring when focused, `error` outline and a message under the field when invalid.
- **Buttons.** Three kinds: primary (accent fill), secondary (outlined) and quiet (no
  outline, for toolbars and lists). All stock `ui.button` calls move to one of them.
- **Status bar.** The rebuild dot and message on the left, then the selection's name, then on
  the right the configuration, the sketch state and the units chip. Text in `small`.
- **Tooltips.** `small` text on `surface_raised`, at most 280 pt wide, with the shortcut in a
  key chip on the right (`Fillet   Ctrl+F`).
- **Windows and dialogs.** Heading in `heading`, 16 pt margins, the buttons at the bottom
  right with the primary button last. Error text uses `error` and the details stay folded
  under Details, as `feature_error` and `file_failure` already do.
- **Keyboard focus.** Every interactive custom widget draws the `focus` ring when it has
  keyboard focus. Today most custom widgets draw nothing.

## Icons

The icons stay painted in code in `paint_icon`, and keep their names and meanings. They
are redrawn to one specification:

- A 20 × 20 grid, drawn at 16 in rows and at 24 in the command bar (20 compact).
- One stroke weight: 1.5 at 20, scaled with the icon, never thinner than 1 physical pixel.
- Round joins and caps; corners on a 1-unit radius.
- The accent marks only what the command *does* (the new face, the cut, the pattern
  direction), never decoration. Each icon has at most one accent element and one tinted
  fill.
- Disabled icons use `text_disabled` for ink and accent alike.

A test renders every icon to a contact sheet under `target/` at 16, 20 and 24 points in both
themes, so a reviewer can check them side by side. The first pass redraws the icons that
are hardest to tell apart today: Revolve and Revolved Cut, Fillet and Chamfer, and the four
standard-view icons.

## Viewport

### View cube

An interactive cube replaces the static triad in the bottom-left corner. Clicking a face
turns the camera to that view; an edge or a corner turns it to the view between them. Two
arrows rotate the view 90° in its own plane. Dragging the cube orbits the camera. The cube
draws its faces' names (Front, Top, Right, …) in `small`, sits on `surface_raised` at
level 1, highlights the face under the cursor in `select_fill`, and moves the camera with
the `camera` motion. The axis lines stay at its corner in `axis_x`, `axis_y` and `axis_z`.
Each part of the cube is reported as a button named after its view (`Front view`,
`Top-Front-Right view`), so the harness and scripts can click it.

**REA comes first.** A view cube is common to many CAD tools, but if this one is meant to
behave like SOLIDWORKS' own orientation controls, the REA process in CLAUDE.md applies:
study the published help, write `docs/re/view-orientation.md`, then build from it. Until
then, the cube is AnvilCAD's own design and matches only the views and shortcuts AnvilCAD
already has.

### View toolbar

The floating view toolbar gains:

- A **standard views** drop-down holding all the views from the View menu, alongside the
  four quick buttons already there.
- **Display style:** Shaded with edges (exists), Shaded, Wireframe. Hidden Lines Visible and
  Hidden Lines Removed join only when the renderer can draw them, so no button ever does
  nothing.
- **Section View**, opening the existing Section View window.

It keeps its place at the top centre, its labels and its shortcuts.

### Model look

In `render.rs`, in order of cost:

1. **Better light.** A hemisphere ambient (a lighter sky colour above, a darker ground colour
   below) instead of a flat 0.38, a key light and a dimmer fill light from the opposite
   side, so turned-away faces keep their shape. A slight rim term so silhouettes separate
   from the background.
2. **Cleaner edges.** Silhouette edges drawn a little heavier than feature edges.
3. **A ground plane, off by default.** A faint grid and a soft contact shadow under the part,
   switched on from the view toolbar.
4. **Ambient occlusion, later.** Screen-space AO only if it can be measured to keep orbiting
   at 60 fps on lavapipe with a large test model, chosen and committed in slice 6. Otherwise it stays out.

Model colours stay overridable through `anvil.theme`.

### Selection feedback

- **Pre-highlight.** The face or edge under the cursor fades in to `hover` within `fast`;
  edges thicken by 1 pt.
- **Selection chip.** A small level-1 chip in the bottom-right corner of the viewport names the
  selection (`Face of Boss-Extrude1`, `3 edges`), with a ✕ to clear it. It is reported as a
  label so scripts can read it.
- **While picking** edges or faces for a feature, picked items use `pick` and the one under the
  cursor `pick_hover`, and the chip shows the count.

## Rollout

Each slice is one pull request. It works end to end, changes no labels, and keeps every
harness script in `docs/agent/` passing.

| # | Slice | Done when |
|---|---|---|
| 1 | **Colour tokens.** Add the new roles, move all 41 literals onto them, darken light `warning` and `ok`. | No literals outside the palettes (tested); the contrast test passes in both themes; overrides work for the new names. |
| 2 | **Inter and the type scale.** Font build script, bundled fonts, licence, type tokens, every `.size()` call moved to a token. | Digits line up in fields (tested by measuring glyph advances); kerning present (tested on "AV" and "To"); the binary grows by less than 600 KB. |
| 3 | **Spacing, density and components.** 4-pt grid, themed buttons and fields everywhere, property-panel header, status bar, tooltips with key chips, focus rings, the Compact option. | No stock `ui.button` left in the main window; Compact works from the View menu, `init.lua` and the command list; `docs/examples/init.lua` still loads. |
| 4 | **Icons.** The icon specification, the contact-sheet test, the redraw. | The contact sheet reviewed in both themes at all three sizes. |
| 5 | **Viewport UI.** Selection chip and pre-highlight, then the view-toolbar additions, then the view cube (after its REA spec if needed). | Each control clickable from the harness by label; the cube's camera moves land on the exact view the shortcuts give. |
| 6 | **Model look.** Lighting, then edges, then the optional ground. | Frame time measured before and after on the same model; orbiting stays at 60 fps on lavapipe. |
| 7 | **Motion and the System theme.** Motion tokens, Reduce Motion, Theme ▸ System. | Harness output unchanged after `wait`; Reduce Motion makes every transition instant. |

The System theme could ship with slice 1 if wanted, since it is small and independent.

### Checking each slice

- Before the first slice, capture a "before" set with the harness: the sample part, a feature
  being edited, a sketch being edited, an assembly, a drawing, the Check Design window and
  the command palette, each in light and dark, at 1400 × 880 and 1000 × 680, at scale 2.
  Keep it under `target/ui-refresh/before/`. Every slice captures the same set as "after"
  and the pull request shows the pairs that changed.
- Run `scripts/winvm/winvm check` for slices 2 and 6 (font rendering and GPU shading can
  differ on Windows), and `scripts/linuxvm/linuxvm check` with `--headless-wayland` for
  slice 2.
- Slice 6 records frame times before and after.

## Open questions

1. **Inter's disambiguation alternates.** Inter offers stylistic sets and character variants
   for an `l` with a tail, a serifed `I` and a slashed zero; check their exact tags in the
   release used. Should zero be slashed? A slashed
   zero helps read part numbers but adds noise to every dimension. Proposed: tailed `l` and
   serifed `I`, plain zero.
2. **Inter's licence terms.** Inter is under the SIL Open Font License 1.1. Check the
   release's `LICENSE.txt` for a Reserved Font Name before shipping the modified build; the
   rename in step 5 of the font build keeps us clear either way.
3. **The view cube's behaviour.** Decide whether it should follow SOLIDWORKS' orientation
   behaviour (REA first) or stay AnvilCAD's own.
4. **Regrouping the Features tab.** Agree the regrouping under "Command groups" or keep
   today's groups.
5. **The dark theme's viewport gradient.** The model may read better on a
   flatter, darker background than today's `#34393f` to `#1a1c1f`. Settle it with
   screenshots in slice 6.
