# Sheet metal: parameters, base flange, flange, hem and flat pattern

What AnvilCAD's sheet-metal features should do, and how it was worked out. Issue #91 covers
the parameters, Base Flange, Flange and Hem; issue #92 the flat pattern, its DXF and bend
table, and unfolding and refolding (see "Flat pattern" at the end). The design-for-manufacturing checks that already exist
for sheet metal are in `crates/anvil-model/src/dfm.rs`.

## How this was studied

REA (rea-agents 7.0.0, from the official npm package, run with `npx`) was run on published
SOLIDWORKS information only. No SOLIDWORKS software, installer, library or binary was used or
analysed, and none is installed on the machine the study was done on. No sample files were
used.

Each page was captured with REA's browser scenario command, which loads the public page in a
temporary headless profile of the machine's Google Chrome and records the page's
accessibility tree as Evidence:

```bash
npx -y rea-agents@7.0.0 capture-browser-scenario ./scenario.json --format json
```

with a scenario of the form

```json
{
  "browser": { "mode": "launch", "executable_path": "<Google Chrome>" },
  "start_url": { "url": "<page>" },
  "actions": [ { "step_id": "settle", "action": "wait_for_timeout", "duration_ms": 3000 } ],
  "capture": { "at_end": ["accessibility", "url"] }
}
```

The pages were found with a web search of help.solidworks.com on 2026-11-30. Every capture
reported `completeness: complete`. Captures larger than REA's default result budget were
read back from REA's retained-Evidence cache.

| Source | Version (page footer) | REA Evidence |
|---|---|---|
| Base Flange PropertyManager, SOLIDWORKS Design Help, <https://help.solidworks.com/2022/english/SolidWorks/sldworks/r_base_flange_propertymanager.htm> | 2022 | `ev_c25422f6f123058ac0da7add82075373857bbfbbd714bb621bc0d6282cc391b0` |
| Creating a Base Flange, <https://help.solidworks.com/2017/english/solidworks/sldworks/hidd_sheet_metal_dve_base_feat.htm> | 2017 | `ev_61db1506ffe6ac9802e65ec61706de494c1136858af1d7a3552e240aa6c1d9a4` |
| Editing the Default Bend Radius, Bend Allowance, Bend Deduction, or Relief Type, <https://help.solidworks.com/2017/english/solidworks/sldworks/hidd_sheet_metal_feature.htm> | 2017 | `ev_9a86e4cc080a8eab338130136439f29d3900ec4e483a94fa44e3f08b5f0648cf` |
| K-Factor, <https://help.solidworks.com/2022/English/SolidWorks/sldworks/c_K_Factor.htm> | 2022 | `ev_cf37e1793a564857b788eb794b3b6f4f1a0cd91c91ada945542877942181b758` |
| Edge-Flange PropertyManager, <https://help.solidworks.com/2019/english/SolidWorks/sldworks/HIDD_FEAT_SM_EDGE_FLANGE.htm> | 2019 | `ev_a38bbec929eb208eff4f9fbf1958bc686db42d07a39f423ab88802b65dd7ecf8` |
| Edge Flanges, <https://help.solidworks.com/2023/english/SolidWorks/sldworks/c_edge_flanges.htm> | 2023 | `ev_0aee9ecbb15f65fa5121531527dd6d2482676622ec5eeb5a2cb639333c5c467b` |
| Bend Positions, <https://help.solidworks.com/2018/english/SolidWorks/sldworks/c_bend_positions.htm> | 2018 SP05 | `ev_4e5297f3f48e61e01de366b11c9579a168523a7c11c7e56d55db416490b10623` |
| Hem PropertyManager, <https://help.solidworks.com/2024/English/SolidWorks/sldworks/HIDD_SM_HEM.htm> | 2024 SP05 | `ev_6bd9cddaeb463af995e49242b925341441416da76c089d905adaa0b0d5a33278` |
| IHemFeatureData Interface Properties, SOLIDWORKS API Help, <https://help.solidworks.com/2012/english/api/sldworksapi/SolidWorks.Interop.sldworks~SolidWorks.Interop.sldworks.IHemFeatureData_properties.html> | API Help 2012 | `ev_df90dd0c5c38dffe4fb190c7a1e4abae920ef4c08e79cb1f9739c19a1a343f6b` |

The findings below paraphrase those pages; no text, image or icon was copied. The pages'
pictures were not available to REA (only their file names), so anything they alone show is
listed as unknown.

## What the published documentation says

Observed (stated on the pages):

### Parameters

- A sheet-metal part carries default bend parameters in one item of its feature tree. They
  are edited by editing that item (Editing the Default Bend Radius...).
- The defaults are: thickness, bend radius, a bend allowance type with its value, and an
  automatic relief type (Base Flange PropertyManager; Creating a Base Flange).
- The thickness and bend radius given to the base flange become the defaults for the part's
  other sheet-metal features (Creating a Base Flange).
- The bend allowance type is one of a bend table, a K-factor, a bend allowance, a bend
  deduction or a bend calculation table. The K-factor, allowance and deduction take a typed
  value; the two table types take a table (Base Flange PropertyManager).
- The K-factor is the position of the neutral sheet as a fraction of the thickness, measured
  from the inside face. With it the bend allowance is BA = pi (R + K T) A / 180, R the inside
  bend radius, T the thickness and A the bend angle in degrees, the angle through which the
  material is bent (K-Factor).
- The K-factor may differ between configurations and may come from a gauge table
  (K-Factor). Parameters may be linked to the part's material (Base Flange
  PropertyManager).
- Relief types include rectangular, obround and tear; rectangular and obround reliefs are
  sized by a ratio or by a width and depth (Base Flange PropertyManager; Hem
  PropertyManager).

### Base flange

- The base flange is the first feature of a sheet-metal part, made from a sketch; adding it
  marks the part as sheet metal and adds bends where needed (Creating a Base Flange).
- The sketch may be one open contour, one closed contour, or several closed contours one of
  which contains the others (disjoint closed contours are also mentioned). Splines are not
  allowed in open contours (Creating a Base Flange).
- An open contour is extruded with an end condition and depth (blind, mid plane, up to a
  vertex, surface or offset); a single closed contour has no direction settings (Creating a
  Base Flange; Base Flange PropertyManager).
- "Reverse direction" under the parameters thickens the sketch to its other side (Base Flange
  PropertyManager).

### Edge flange

- An edge flange is added on one or more edges of the sheet; its thickness is the part's
  (Edge Flanges).
- By default it stands normal to the base flange at the edge (Edge Flanges).
- It has an angle, and a length with a direction that can be reversed (Edge-Flange
  PropertyManager).
- The length is measured from the outer virtual sharp, the inner virtual sharp, or, for
  bends over 90 degrees, the tangent bend. A virtual sharp is where the two faces would meet
  without the bend (Edge-Flange PropertyManager).
- The length may instead run up to a vertex or up to an edge of another body (Edge-Flange
  PropertyManager).
- The bend position is one of: material inside, material outside, bend outside, bend from
  virtual sharp, or tangent to bend (Edge-Flange PropertyManager; Bend Positions).
- Bend Positions describes them on a side view in which the fixed sheet stands up and the
  flange turns over its top: with *material inside* the top of the flange is level with the
  top of the sheet; with *material outside* the bottom of the flange is level with the top of
  the sheet; with *bend outside* the bottom of the flange is a bend radius above it. *Bend
  from virtual sharp* keeps the dimension to the original edge; *tangent to bend* keeps the
  flange tangent to the side face at the edge and is valid for bends over 90 degrees.
- A flange may use its own bend radius and bend allowance instead of the part's, and add
  relief cuts (Edge-Flange PropertyManager).
- Flanges on curved edges are possible in some cases (Edge Flanges).

### Hem

- A hem is added on one or more edges (Hem PropertyManager).
- Its position is *material inside* or *bend outside*, and it can be reversed to the other
  side of the sheet (Hem PropertyManager).
- Its type is closed, open, tear drop or rolled (Hem PropertyManager).
- Closed and open hems have a length; the open hem also a gap distance; tear drop and rolled
  hems have an angle and a radius (Hem PropertyManager; IHemFeatureData: Length "for closed
  and open hems only", GapDistance "for open hems only", Radius "for tear drop and rolled
  hems only").
- Hems that meet at a corner are mitred, with a miter gap (Hem PropertyManager).

## Silent or ambiguous

- **Material inside and outside at angles other than 90 degrees.** The descriptions use a
  side view of a square flange. Nothing says where the flange sits when it is turned less or
  more than 90 degrees.
- **Where a length is measured along.** Whether a flange's length at an angle other than 90
  degrees runs along the flange or square to the sheet is not said.
- **Where a hem's length is measured from.** Not said.
- **A closed hem's inside radius.** A closed hem folds flat, so its inside radius is zero;
  nothing says how the solid shows the fold.
- **Tear drop and rolled angles.** Their limits and defaults are not given. The pages do not
  say where a tear drop's straight run ends.
- **Defaults.** The default thickness, radius and K-factor are not given.
- **Relief.** How a relief is sized from its ratio, and where reliefs are placed, is not
  given on these pages.

## AnvilCAD's design

Inferences and choices (not from the sources). AnvilCAD uses its own names: the part's
**Sheet metal** parameters, **Base Flange**, **Flange** and **Hem**. Positions are named by
what they keep on the original edge.

### Parameters

- The part holds one set of sheet-metal parameters: **thickness**, **bend radius** (inside
  radius) and **K-factor**. They are created with defaults of 2 mm, 2 mm and 0.5 by the
  first base flange and edited from any base flange's panel. All three take equations and
  variables. They live on the part, not on a feature, so suppressing or deleting a base
  flange does not lose them.
- The K-factor must lie from 0 to 1. The panel shows the allowance it gives a 90 degree bend,
  BA = (pi / 2) (R + K T), so its effect is visible before the flat pattern exists.
- A flange or hem may set its own bend radius; otherwise it uses the part's.
- **Minimum bend radius.** When the part's material is a metal with a minimum bend ratio in
  the material library (`Material::min_bend_ratio`, the same figure Check Design uses), every
  bend with an inside radius below ratio x thickness fails with a message naming the
  material, the radius asked for and the smallest allowed. A closed hem, which is meant to be
  flattened, is exempt.
- Every bend's inside and outside faces are exact cylinders of radius R and R + T on one
  axis, which is what Check Design recognises as a bend.

### Base Flange

- From **closed contours** (one region, with holes for the contours inside it): a plate of
  the thickness, on the sketch plane, thickened along the sketch normal or, reversed, the
  other way.
- From **one or more open contours** of lines and arcs: each contour is thickened to one
  side (left of the contour walked from its first end; reversed, the right), each corner
  between two lines gets a bend of the part's radius on its inside, and the strip is
  extruded **blind** by the depth, reversed, or **mid plane**. A sketch arc is kept as a bend
  of its own radius. This is the thin-feature wall of `docs/re/extrude-revolve.md` with rounds
  at its corners (`crate::thin::wall_profiles`).
- Splines and ellipses are refused in open contours (as in the sources) because their
  offsets are not exact cylinders.
- Several base flanges join the part where they touch, like bosses.
- Up-to end conditions are left for later.

### Flange

The flange goes on one straight edge between a broad face of the sheet and the narrow face
across its end; the two must meet square. Looking along the edge, take the end face's
outward normal as *u*, the broad face's outward normal as *v* and the edge at *u = v = 0*.
The sheet lies in *u <= 0*, *-T <= v <= 0*. The flange turns towards +v (reversed, towards
the other broad face). With bend start *u0*, inside radius R and angle A (0 < A < 180), the
bend is centred at *(u0, R)*; its inside face runs from *(u0, 0)* and its outside face from
*(u0, -T)*, both through A. The straight part follows, the full length of the edge.

- **Positions.** The virtual sharps of a bend lie at *u0 + R tan(A/2)* (inside, on
  *v = 0*) and *u0 + (R + T) tan(A/2)* (outside, on *v = -T*).
  - *Outside face on the edge* (SOLIDWORKS's material inside): the outer virtual sharp lies
    on the original end face, *u0 = -(R + T) tan(A/2)*. At 90 degrees the flange's outside
    face is flush with where the edge was, as the sources describe.
  - *Inside face on the edge* (material outside): the inner virtual sharp lies on the
    original end face, *u0 = -R tan(A/2)*. At 90 degrees the flange's inside face is flush
    with the original edge.
  - *Bend at the edge* (bend outside): *u0 = 0*; the bend is added beyond the original edge
    and the flange's inside face is a bend radius beyond it.
  - The sheet between *u0* and the old edge is trimmed away first, over the edge's length.
  - Bend from virtual sharp and tangent to bend are left for later.
- **Length** runs along the flange, from the outer virtual sharp (default) or the inner
  one, to the flange's end. So the straight part is *L - (R + T) tan(A/2)* or
  *L - R tan(A/2)*, and must be more than zero; otherwise the flange fails and says the
  shortest length that works.
- Angles are limited to more than 0 and less than 180 degrees, where virtual sharps exist.
- One edge per flange. Several edges, mitred corners, partial-length flanges (editing the
  profile), up-to-vertex lengths, reliefs and custom bend allowance are left for later.

### Hem

A hem uses the same frame as a flange and folds back over the broad face (reversed, the other
one). Its position is *fold outside on the edge* (material inside: the fold's outside lies
on the original end face, *u0 = -(R + T)*) or *fold at the edge* (*u0 = 0*). Lengths run from the
outside of the fold to the end of the hem, so the straight part is *L - (R + T)*.

- **Closed:** inside radius 0. The outside of the fold is a half cylinder of radius T, and
  the return lies flat on the sheet, so in the solid the two layers are one: the part is
  2T thick under the hem.
- **Open:** inside radius *gap / 2*; the return runs parallel to the sheet, *gap* above it.
- **Teardrop:** a bend of the given inside radius through the given angle (more than 180, up
  to 270 degrees; default 225), then a straight run along the bend's last tangent until it
  meets the sheet, where it rests. The eye between the bend, the run and the sheet is left
  open along the edge. The run must land on the sheet; otherwise the hem fails.
- **Rolled:** a bend of the given inside radius through the given angle (more than 0, up to
  270 degrees; default 225), with no straight run.
- One edge per hem; mitres between hems are left for later.

### In the tree, saving and undo

Each Base Flange, Flange and Hem is a feature in the tree with its own panel; it can be
edited, suppressed, rolled back past and deleted, and saves and reopens with the part. The
parameters save with the part and change with undo and redo like any other edit.

### Check Design

The results must pass Check Design's sheet-metal checks: one thickness throughout (a closed
hem's doubled layer, exactly 2T, is recognised as a hem rather than a change of thickness;
where hems cover most of the part, so that most readings are 2T, the sheet is taken as the
thinner reading when at least 5 % of the part's area has it),
each bend an inside and outside cylinder T apart, bend radii at or above the material's
minimum, and flanges at least 4T long.

## Testable statements

Closed-form references for T thickness, R inside radius, A bend angle in radians, W the
edge's length:

- A plate base flange from a closed W x H rectangle has volume W H T.
- An open L contour with legs a and b (sketch line lengths, thickness to the inside) and
  depth D has volume D (T (a + b - 2 (R + T)) + (pi / 4) ((R + T)^2 - R^2)), its bend faces
  are cylinders of radius R and R + T.
- A flange at the edge (bend outside) adds W ((A / 2)((R + T)^2 - R^2) + T s), s the
  straight part, and its far face lies at *u = R + T* (at 90 degrees).
- With the outside face on the edge at 90 degrees, the part's extent across the edge is
  unchanged and the volume changes by W (pi/4 ((R + T)^2 - R^2) + T s - T (R + T)).
- An open hem adds W (pi/2 ((R + T)^2 - R^2) + T s), and its return's top face lies at
  *v = gap + T*.
- A closed hem adds W (pi T^2 / 2 + T s).
- The 90-degree bend allowance with R = 2, T = 2, K = 0.5 is (pi/2)(3) = 4.712389 mm.

## Left for later

Relief types and relief cuts, bend tables and the bend allowance, bend deduction and
calculation-table types, gauge tables, parameters linked to the material, several edges per
flange or hem with mitred corners, partial-length flanges, up-to-vertex and up-to-edge
lengths, tangent-bend lengths, the bend-from-virtual-sharp and tangent-to-bend positions,
flanges on curved edges, per-feature bend allowance. The flat pattern (#92) follows.

# Flat pattern (issue #92)

## How this was studied

As for #91: REA (rea-agents 7.0.0, run with `npx`) captured published SOLIDWORKS help pages
with its browser scenario command and the scenario shown above, on 2026-12-06, after a web
search of help.solidworks.com. No SOLIDWORKS software, installer, library, binary or file was
used, and none is installed on the machine. Every capture reported `complete` for each step.

| Source | Version (page footer) | REA Evidence |
|---|---|---|
| Flat-Pattern PropertyManager, <https://help.solidworks.com/2022/english/SolidWorks/sldworks/r_flat_pattern_propertymanager.htm> | 2022 SP05 | `ev_70c892e32a58c7fd438b36567836fe9f569152f9e2d880a46c84c9fac43c1326` |
| Unfold/Fold, <https://help.solidworks.com/2017/English/SolidWorks/sldworks/HIDD_FEAT_SM_FOLD_UP_DOWN.htm> | 2017 SP05 | `ev_d1b4323afea2c4db0982d70a3085d77e0b6e74dfed4b2f2c04fdfbf256b768d6` |
| Cutting Across Sheet Metal Bends, <https://help.solidworks.com/2019/english/SolidWorks/sldworks/t_Cutting_Across_Sheet_Metal_Bends.htm> | 2019 SP05 | `ev_1e2cffecde9462a5478f0a197dc392383fdda1f8d98ce2979f9df423208ed0e9` |
| Exporting Sheet Metal Parts to DXF or DWG Files, <https://help.solidworks.com/2019/english/SolidWorks/sldworks/c_exporting_to_dxf_or_dwg_files.htm> | 2019 SP05 | `ev_6b8a273b2070c430dc368b1126ac678e24f414ae39898d138136cad8df3020a1` |
| Saving Sheet Metal Flat Patterns as DXF Files, <https://help.solidworks.com/2020/English/SolidWorks/sldworks/t_Saving_Sheet_Metal_Flat_Patterns_DXF_Files.htm> | 2020 SP05 | `ev_91873636f0484c8d57242e0f663562b00e1d14eff320feb5707255b2b5ae8981` |
| Exporting Bend Line Directions, <https://help.solidworks.com/2012/english/solidworks/sldworks/c_mapping_bend_directions_when_exporting_to_dxf_dwg_files.htm> | 2012 SP05 | `ev_c1af161ca5977f04c4d6816052e270078de3780fdbdc61ff0dd8adb1a5ce27c6` |
| Bend Tables, <https://help.solidworks.com/2017/english/Solidworks/sldworks/c_Bend_Tables.htm> | 2017 SP05 | `ev_ee8277faf7f1235d125d1193226e76848988f671cabc687665a175661caebdd9` |
| Sheet Metal Bend Line Notes, <https://help.solidworks.com/2017/english/SolidWorks/sldworks/c_Sheet_Metal_Bend_Line_Notes.htm> | 2017 SP05 | `ev_96e2e2fde4316615168c634137ff551176afc826247bb10d500369745428fa18` |
| Flattening Sheet Metal Bends, <https://help.solidworks.com/2022/English/SolidWorks/Sldworks/t_Flattening_Sheet_Metal_Bends.htm> | 2022 SP05 | `ev_24626542d2d2cbca5f317defb7a0748134206414ec822d30dc757b3b874a0dc0` |

The findings paraphrase the pages; nothing was copied. Their pictures were not available.

## What the published documentation says

Observed:

- **Flat pattern.** A sheet-metal part has a flat-pattern item at the end of its tree.
  Unsuppressing it, or a Flatten command, shows the whole part flat; suppressing it folds the
  part again. Bend lines are shown by default with the flat pattern and can be hidden
  (Flattening Sheet Metal Bends).
- The flat pattern has a **fixed face**, a face that does not move (Flat-Pattern
  PropertyManager). Options there merge coplanar faces so no lines show in bend regions,
  keep scribed faces, simplify curved edges, show corner-relief slits, set corner options and
  a grain direction (Flat-Pattern PropertyManager).
- Corner treatments are applied only when the whole part is flattened, so the flat pattern
  can differ from the same part unfolded with Unfold (Flattening Sheet Metal Bends).
- **Unfold and Fold** are features that flatten, and bend again, one, several or all bends,
  each about a fixed face (a planar face or a straight edge). Their intended use is a cut
  across a bend: Unfold the bend, cut across it, then Fold it again (Unfold/Fold; Cutting
  Across Sheet Metal Bends).
- **DXF.** The flat pattern can be written to DXF from the part, without flattening it or
  making a drawing, for punch-press and laser-cutting software; bend lines can be left out
  (Exporting...; Saving...). Up and down bend lines can be put on separate layers by a
  mapping set at export (Exporting Bend Line Directions).
- **Bend table.** In a drawing's flat-pattern view, a bend table lists each bend's tag,
  direction, angle and inner radius (Bend Tables). Bend-line notes give the same per bend
  and update when the bend's angle, direction or radius changes (Sheet Metal Bend Line
  Notes). Flipping the view or choosing the opposite fixed face swaps UP and DOWN (from the
  same page's search summary; the captured page itself lists the controls without saying
  so).

## Silent or ambiguous

- **Where a bend line lies** in the bend region (start, centre or end), and whether bend
  region edges are drawn too, is not said.
- **What makes a bend UP or DOWN** is not defined beyond its dependence on the side viewed.
- **The DXF's layers, entity types and units** are not given; the layer names come from a
  mapping the user sets.
- **A closed hem's flat length** (inside radius 0) is not given.
- **What a bend table is when not in a drawing**, and whether it can be exported as a file,
  is not said.
- Whether DXF output has exact arcs and circles or splines is not said.

## AnvilCAD's design

Inferences and choices, not from the sources.

### Developed length

Every bend of inside radius R through A (radians) takes BA = A (R + K T) of flat sheet, the
K-factor formula above, with the part's K-factor. A closed hem's fold has R = 0, so takes
A K T = pi K T. Flat lengths therefore match the closed forms exactly:

- A flange with straight part s (see "Flange") adds BA + s past where its bend starts, and the
  sheet is trimmed back to where the bend starts, so the flat length across a plate of
  length P with a square flange at outside face on the edge is
  P - (R + T) + (pi / 2)(R + K T) + s.
- An open base flange's flat length is the sum of its straight parts and its bends' BA.
- A teardrop's run is measured along the neutral sheet, from the end of its bend to where
  the neutral sheet meets the face it rests on.

### Flat pattern

**Flat Pattern** is a command on the Sheet Metal tab that shows or hides the part flattened.
It is a view, not a feature: hiding it leaves the part exactly as it was, and it is
recomputed whenever the part changes. The fixed face is on the first base flange: for a
plate, its face on the sketch normal's side, so the flat pattern lies where the plate is; for
a bent profile, the face of its first wall that the sketch line runs along. Picking another
fixed face is left for later. While a feature or sketch is being edited, the folded part
shows.

- The flat pattern has the outline of the sheet, its holes, and a **bend line** at the
  centre of each bend region, across the sheet's full width.
- **UP** means the bend lifts the sheet beyond it towards a viewer looking at the flat
  pattern from the fixed side; DOWN the other way.
- Cuts and holes made after the bends (Cut, Hole and the like) are carried into the flat
  pattern when they pass square through a flat wall of the sheet. A cut that reaches into a
  bend, a cut at an angle to the sheet, or added material that is not sheet makes the flat
  pattern fail and say which: unrolling cuts across bends needs Unfold and Fold.
- The flat pattern needs one sheet: a part with several base flanges, or a base flange of
  several open profiles, says so. Base flanges whose sketch arcs meet their neighbouring
  lines at a corner rather than tangent say so too.
- Corner treatments, reliefs, merging options and grain direction are left for later.

### DXF and bend table

**Export Flat Pattern DXF** (the Export DXF button in the Flat Pattern group) writes the flat pattern as AutoCAD R12 ASCII DXF (as the drawing
exporter does), in millimetres, one unit per millimetre, with the fixed side facing the
viewer:

- layer `OUTLINE`: the outline and holes, as exact `LINE`, `ARC` and `CIRCLE` entities;
  ellipses and splines from a base flange sketch as `POLYLINE`s within 0.01 mm, since R12
  has neither;
- layers `BEND_UP` and `BEND_DOWN`: one `LINE` per bend line, on a `DASHED` linetype.

**Export Bend Table** (the Bend Table button) writes CSV, one row per bend in tree order: tag (B1, B2...),
direction (UP or DOWN), angle in degrees, inner radius, K-factor, bend allowance, and the
feature the bend belongs to. The same table shows in the Flat Pattern panel.

### Unfold and Fold

Unfold and Fold as features in the tree are part of #92 but are left to a later change. Until
then the flat pattern refuses cuts across bends with a message saying so.

## Testable statements (flat pattern)

- A plate base flange's flat pattern is its sketch outline, with area W H.
- An L-shaped open base flange with straight parts a' and b' and depth D flattens to a
  rectangle (a' + b' + (pi / 2)(R + K T)) x D.
- A square flange at the edge (bend at the edge) on a LEN x W plate flattens to
  (LEN + (pi / 2)(R + K T) + s) x W, s = L - (R + T), with one bend line at
  LEN + (pi / 4)(R + K T).
- A closed hem at the edge adds pi K T + s.
- These hold for several T, R and K.
- The DXF read back has one `LINE` per straight edge of the outline, a `CIRCLE` per round
  hole, and one line per bend on `BEND_UP` or `BEND_DOWN`.
