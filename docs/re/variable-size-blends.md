# Variable-size fillets and chamfers

What AnvilCAD's fillet and chamfer should do when their size changes along the edge, and how
it was worked out. It extends [fillet-curved-edges.md](fillet-curved-edges.md) (the rolling
ball, profiles and chamfer kinds) and [shell-and-fillet.md](shell-and-fillet.md). Issue #144.

## How this was studied

REA (rea-agents 7.0.0, from the official npm package, run with `npx`) was run on published
SOLIDWORKS information only. No SOLIDWORKS software, installer, library or binary was used or
analysed, and none is installed on the machine the study was done on.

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

The pages were found with a web search of help.solidworks.com. Every capture reported
`completeness: complete`.

| Source | Version | REA Evidence |
|---|---|---|
| Variable Size Fillets, SOLIDWORKS Design Help, <https://help.solidworks.com/2024/English/SolidWorks/sldworks/r_Variable_Size_Fillet.htm> | SOLIDWORKS 2024 | `ev_e961f8bbfa1d95c24effad0dded749f8af24a603170a74d0c9bedefeb882f53c` |
| Variable Size Fillets, SOLIDWORKS Design Help, <https://help.solidworks.com/2021/english/Solidworks/sldworks/r_Variable_Size_Fillet.htm> | SOLIDWORKS 2021 | `ev_96fcc4e618a22fc34293d1379b71a1c89b93f425799d9eefbbc3d107938fccc6` |
| Using Variable Radius Control Points, SOLIDWORKS Design Help, <https://help.solidworks.com/2020/english/SolidWorks/sldworks/c_Using_Variable_Radius_Control_Points.htm> | SOLIDWORKS 2020 SP05 (page footer) | `ev_7fa2805befb3543daf8e66e10119d3d5dadccd9fe95edd808db142af3b503b95` |
| Creating a Variable Size Fillet, SOLIDWORKS Connected tutorial, <https://help.solidworks.com/2024/english/swconntutorial/t_tut_fillets_creatie_variable.htm> | 2024 SP05 (page footer) | `ev_2c65590601a35742b6faedca9ad5c571eab912091102d2cebfa975a0a350c3bd` |
| Create Variable Radius Asymmetric Elliptical Fillet Example (VBA), SOLIDWORKS API Help, <https://help.solidworks.com/2017/english/api/sldworksapi/create_asymmetric_elliptic_fillets_example_vb.htm> | API Help 2017 SP05 (page footer) | `ev_49e38118ddd8c9a9cb3e63e016891ae727fd4b1ff2c67fee8d0ab65bfe72451b` |
| Asymmetric Fillets, What's New in SOLIDWORKS, <https://help.solidworks.com/2015/english/whatsnew/t_asymmetric_fillets.htm> | SOLIDWORKS 2015 SP05 (page footer) | `ev_29641736fcae8a0f64597a3ff410f69a8f35fd33edb282f6877b1f543db89eae` |
| Create Zero Radius Fillet Using SOLIDWORKS Split Line, GoEngineer (a SOLIDWORKS reseller's published tutorial), <https://www.goengineer.com/en-us/blog/create-zero-radius-fillet-using-solidworks-split-line> | not stated | `ev_9ae2b890c195a0809bff990e3813c446471b80672a8dea83a851945945807726` |

The 2024 and 2021 Variable Size Fillets pages say the same in the parts used here. No sample
files were used. The findings below paraphrase those pages; no text was copied.

The closed-form test cases come from brep-bench (<https://github.com/bmander/brep-bench>,
MIT/Apache-2.0), cases `fillet/variable-radius-edge`, `fillet/variable-radius-to-a-point`,
`fillet/variable-radius-obtuse-edge`, `fillet/variable-radius-concave-edge`,
`fillet/variable-radius-semicircular-rim`, `chamfer/variable-distance-edge` and
`chamfer/variable-distance-semicircular-rim` (default branch as of 2026-11-30). They are
mathematical descriptions of solids, not SOLIDWORKS material.

## What the published documentation says

Observed (stated on the pages):

- A variable size fillet has radii that vary; control points help define it (Variable Size
  Fillets).
- The user gives a radius at each vertex of the selected edges (tutorial: "a different radius
  for each vertex"). The dialog lists the vertices and the control points under one list of
  attached radii; a value is typed and applied to the selected entries, and a "set all"
  button applies it to every entry (Variable Size Fillets).
- Each edge gets a number of control points ("Number of Instances"). By default there are
  three, at 25 %, 50 % and 75 % along the edge between the vertices' radii. A control point's
  position is a percentage along the edge, set in its callout or by dragging. Adding or
  removing points through the count puts them back at equal spacing (Using Variable Radius
  Control Points).
- A control point may be left without a value (Using Variable Radius Control Points: "any
  number of control points or leave them as unassigned").
- With several edges, the guidance is to give a vertex its radius before its control points'
  (Using Variable Radius Control Points).
- Two transitions: *smooth*, where the radius changes smoothly from one value to the next,
  and *straight*, where it changes linearly between them (Variable Size Fillets).
- Symmetric fillets take one radius per entry; asymmetric ones two distances per entry, one
  for each side, with a button to swap them (Variable Size Fillets; Asymmetric Fillets). The
  API example creates an asymmetric variable fillet from two arrays of per-vertex values and
  reads them back per vertex (API example).
- The symmetric variable fillet's profile may be circular, conic rho, conic radius or
  curvature continuous; the asymmetric one's elliptic or conic rho (Variable Size Fillets).
- A radius of zero is allowed at an edge's end vertices but not at a control point between
  them; to reach zero mid-edge users split the edge to make a vertex there (GoEngineer
  tutorial). This comes from a reseller's tutorial, not Dassault's own help.

Silent or ambiguous:

- What parameter "percentage along the edge" measures (length or the curve's own
  parameter). AnvilCAD uses length, which is what a user reading a percentage expects, and
  which is the same thing on lines and arcs.
- The exact curve of the *smooth* transition. The pages say only that it is smooth.
- What happens to a control point left without a value. AnvilCAD skips it: the size there
  is interpolated from its neighbours, which is what "unassigned" suggests.
- Variable-distance *chamfers*. The published chamfer pages ([fillet-curved-edges.md]
  sources) describe no variable chamfer. AnvilCAD offers one anyway (issue #144, and two
  brep-bench cases): the same stations and transitions as the fillet, applied to an
  equal-distance or two-distance chamfer. This is AnvilCAD's own feature, not a match for a
  SOLIDWORKS one.

## AnvilCAD's design

Inferences and choices (not from the sources):

- **Stations.** A variable blend's size is set at *stations*: an edge of the run and a
  fraction of that edge's length from its start vertex (0 and 1 are its vertices). Each
  station has the size (radius or distance) and, for a two-distance chamfer, the second
  distance. A station on a vertex shared by two edges of a run counts once.
- **Interpolation.** Between stations the size is a function of length along the whole run.
  *Straight*: linear between neighbouring stations. *Smooth*: a monotone piecewise cubic
  (Fritsch–Carlson), which passes through every station, has a continuous slope, and never
  overshoots past its neighbours, so a size never dips below the smaller of two stations or
  goes negative. Before the first station and after the last on an open run the size is
  held at the end station's value; on a closed run the stations wrap round.
- **Sections.** Each cross-section is the constant-size section of
  [fillet-curved-edges.md](fillet-curved-edges.md) at the size there: the ball of that
  radius touching both faces, or the chamfer's chords of those distances, in the plane square
  to the run. So a straight-transition fillet on a straight edge between planes is part of an
  oblique circular cone, as in brep-bench's cases.
- **Past the run's ends** the tool is carried on straight (as for a constant blend), its size
  following the end's slope, but never falling below half the end's size within the tool's
  reach.
- **Zero size.** SOLIDWORKS allows zero at an edge's end vertices, where the round comes to
  a point. AnvilCAD should too, but the tool cannot yet end in a point (its round face would
  need a degenerate edge there, and the boolean would meet the part's corner at that point),
  so for now every size must be a finite number more than zero, and zero is refused with a
  message saying so. brep-bench's `fillet/variable-radius-to-a-point` is the case to pass
  when it is added. Zero between the vertices stays refused, as in SOLIDWORKS.
- **Carrying on past an end.** Where the run curves, its straight continuation past an end
  can leave a curved face, so the ball no longer fits between the faces (a half cylinder's
  rim, carried on past the flat face, runs out across the cylinder). The tool is then carried
  on less far: past the end it only has to clear the part's face there. This applies to
  constant blends too, which failed on such rims at larger radii before.
- **Profiles.** Every profile and chamfer kind that the rolling tool makes takes a variable
  size, except the angle-distance chamfer, whose distance varies but whose angle stays
  fixed. The conic-radius profile's shoulder radius stays fixed.
- **Names.** AnvilCAD calls this a *variable* fillet or chamfer and the points *stations*,
  not SOLIDWORKS's names.

## Verification

The kernel is tested in `crates/anvil-brep/src/rolling/variable_tests.rs` against six of
brep-bench's seven closed forms (volume and area): the growing round on a cube edge, on an
obtuse edge, on an inside edge and round a half cylinder's rim, the chamfer with one distance
growing on a cube edge and the chamfer growing round the rim. The seventh, the round
shrinking to a point, waits on zero sizes (above). The interpolation is tested in
`crates/anvil-brep/src/size_law.rs`.

## In the app

The Fillet and Chamfer dialogs have a **Variable size** checkbox (`crates/anvil-app/src/app/variable_size.rs`).
Turned on, it lists each selected edge's two vertices, filled with the feature's size, and
three points along it at 25, 50 and 75 %, left blank. A blank point follows its neighbours:
it is saved as `"size": null`, never as 0. **Points per edge** sets how many points each
edge has, spread evenly (their sizes are cleared, as SOLIDWORKS's help says of its count).
**Set all** gives every vertex and point the feature's size. **Smooth
transition** picks the smooth law; it is off by default, so sizes change in straight steps.
Each entry is checked as it is typed: a size must be more than 0 mm, and a point must lie
strictly between 0 and 100 % at a place no other point on its edge has. A refused entry
stays in its field with the reason under it, and the feature keeps its last good value.
The graphics area marks each station on its edge, with its size beside it.

A vertex is saved as its edge (its two faces) and the face meeting the edge at that end.
A point is saved as a percentage of the edge's length from one of those ends. Both survive
a rebuild as well as the face names do. Edges with no end vertices (a hole's rim) are
refused with a message for now: a point on them could only be measured from the curve's
seam, which moves when the model changes. If a rebuild can no longer find a station's edge
or end face, the feature fails with that reason. It never falls back to one size.
`crates/anvil-model/src/variable_size.rs` holds the model's side and its tests.

Only the exact kernel builds variable blends. The angle-and-distance chamfer keeps one
distance; the app has no two-distance chamfer, so a variable one is reachable only from
the kernel. Where several selected edges meet at a corner, a variable round leaves the
corner as the rounds meet. The ball's corner patch needs one radius.

## Not done yet

- Zero sizes at a run's ends (above).
- The asymmetric (two-distance) variable *fillet*: the kernel has no constant asymmetric
  fillet yet either.
- Variable size on closed edges, which needs a vertex-free way to name where a point is.
- A two-distance variable chamfer in the app, which waits on the two-distance chamfer
  itself reaching the app.
