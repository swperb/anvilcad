# Fastener bosses

What AnvilCAD's Fastener Boss feature does. A fastener boss is a round post standing on a
face inside a shell, with a hole down its middle for a thread-forming screw or a heat-set
threaded insert. It is how two halves of a plastic enclosure are screwed together.
SOLIDWORKS users know the equivalent as the mounting boss, one of its "fastening
features", so AnvilCAD follows its published behaviour where that makes sense and uses its
own name for the feature.

Snap hooks, another of the fastening features, have their own specification in
[snap-hooks.md](snap-hooks.md).

This specification was written before the implementation, to be implemented from. The
implementation is in `crates/anvil-model/src/fastener_boss.rs` (feature, section, insert
table), `crates/anvil-model/src/rebuild.rs` (building it) and `crates/anvil-app/src/app.rs`
(command and editor). It is landed in slices; see "Scope" at the end for what each holds.

## How this was studied

- **Inputs.** Only published information was used:
  - Dassault's public online help for SOLIDWORKS 2025, and the SOLIDWORKS 2013 "What's
    New" tutorial that introduced the head and thread bosses;
  - an insert maker's published dimensions and design guidelines for heat-set inserts
    (N1 below), for the insert table;
  - the fastener table AnvilCAD's Hole feature already has (`docs/re/hole-wizard.md`).

  No SOLIDWORKS software, installer, library or file was downloaded, installed, run or
  analysed. No SOLIDWORKS licence was accepted on the machine used. The sample part the
  2013 tutorial names (`mount_boss.sldprt`, shipped inside the SOLIDWORKS install) was not
  fetched or opened.
- **Retrieval.** The help site renders its articles with JavaScript and refuses a plain
  request. Each article was fetched over HTTPS with a browser user agent, and its text was
  read from the page's embedded `__NEXT_DATA__` JSON
  (`props.pageProps.helpContentData.helpText`), with HTML stripped by a script run with
  `python3 -I`. Page names were found by web search and by following the links inside the
  fetched articles. The text was paraphrased; none of it is copied into this repository.
  The help's pictures, which label the boss dimensions A to I, were not seen; only the
  captions' wording was read.
- **API.** The 2024 API help pages for the mounting boss's feature data were looked for
  under the usual `IMountingBossFeatureData` names and were not found (the site returned
  its "page cannot be found" data). The API was therefore not used.
- **REA.** REA (the `third_party/rea` submodule at `3fc0075`, and its MCP server connected
  to the agent that did this work) was used for its research method:
  - each finding below is marked **Observed** (stated in a cited source), **Inferred**
    (our reasoning from the sources), **Decision** (AnvilCAD's own choice where the
    sources are silent) or **Unknown**;
  - every observation cites its source.

  REA's analysis tools were **not** run. They inspect artifacts (binaries, packages,
  captures, files), and the only lawful inputs for this behaviour are prose documents.
  Pointing REA at SOLIDWORKS software is ruled out by
  [INTEROPERABILITY.md](../../INTEROPERABILITY.md). The `.sldprt` storage of the feature
  was not studied.

## Sources

Base A is `https://help.solidworks.com/2025/English/SolidWorks/sldworks/`. Base W is
`https://help.solidworks.com/2013/English/WhatsNew/`. All were read on 2026-11-30.

| # | Topic | URL | Version |
|---|---|---|---|
| S1 | Mounting Boss PropertyManager | A + `HIDD_DVE_MOUNTING_BOSS.htm` | 2025 |
| S2 | Hardware boss options (head and thread) | A + `r_hardware_boss_options.htm` | 2025 |
| S3 | Pin boss options (pin and hole) | A + `r_pin_boss_options.htm` | 2025 |
| S4 | Varying a fin's direction | A + `t_vary_fin_direction.htm` | 2025 |
| S5 | Fastening features overview | A + `c_Fastening_Features_Overview.htm` | 2025 |
| S6 | Tutorial: adding the head portion | W + `t_add_head_portion.htm` | 2013 |
| S7 | Tutorial: adding the thread portion | W + `t_add_thread_side.htm` | 2013 |
| N1 | CNC Kitchen, "Dimensions & Design Guidelines" for heat-set inserts (metric and UN tables: insert length, insert diameter, hole diameter, minimum wall; blind hole at least the insert length plus 1 mm) | `https://www.cnckitchen.com/s/CNCKitchen_Heat-Set-Insert-Dimensions-and-Design-Guidelines.pdf`, linked from `https://www.cnckitchen.com/blog/tipps-amp-tricks-fr-gewindeeinstze-im-3d-druck-3awey` | not Dassault |
| N2 | CNC Kitchen, "Tips & Tricks for Heat-Set Inserts used in 3D printing" (2021-10-01): holes straight, not tapered; a blind hole about 1 mm deeper than the insert | the blog URL in N1 | not Dassault |
| N3 | Spirol, "How to design the proper hole for heat/ultrasonic inserts": boss diameter two to three times the insert diameter; minimum hole depth the insert length plus two thread pitches | `https://uk.spirol.com/assets/files/ins-wp-how-to-design-the-proper-hole-for-heat-ultrasonic-inserts-uk.pdf` (seen only as a search-result summary, not read in full) | not Dassault |

Other public insert tables were looked at and disagree with N1 by a few tenths of a
millimetre on the hole size (for example 4.0 mm and 3.2 mm are both given for an M3
insert's hole, by different makers, for different insert styles). The right hole depends
on the insert style and the plastic, so N1 is used as one consistent, published set, and
the user can type over any value.

## The feature

- **Observed (S1, S5).** A mounting boss is one feature that adds a round boss to a face,
  with optional fins, and a hole or a pin in it.
- **Observed (S1).** The boss is placed by picking a face, flat or curved. The pick makes a
  point in a 3D sketch, which can then be dimensioned. A point drawn beforehand in a sketch
  can be picked instead, for an exact position. The boss is square to the face at the point
  unless a direction is chosen (curved faces only); *Reverse direction* flips it.
- **Observed (S1).** An optional circular edge can centre the boss on that edge's axis,
  for example to line a boss up with one already on the other half (S7).
- **Decision.** AnvilCAD places fastener bosses like its Hole feature
  (`docs/re/hole-wizard.md`): a fastener boss uses an ordinary sketch on a flat face or
  plane, and puts one boss at each of the sketch's free points (points that are not the
  origin and belong to no line, arc or circle). The bosses stand square to the sketch
  plane, on the side its normal points to: on a face, out of the material, into the
  cavity. *Reverse direction* flips them. One feature therefore places any number of
  bosses of one size, which suits an enclosure's four corner bosses. Curved placement
  faces and the circular-edge option are not offered.
- **Decision.** A new Fastener Boss command works like Hole: with a sketch that has points
  selected or open, it uses that sketch; with a flat face selected, it makes a sketch on
  that face with one point where the face was clicked (or at its middle). *Edit
  positions* opens the sketch.

## Types

- **Observed (S1).** There are two types: a hardware boss, which takes a screw, and a pin
  boss. A hardware boss is either the *head* side (the screw's head goes in from this side,
  through a counterbored hole) or the *thread* side (the screw threads into it). A pin boss
  carries either a pin or a hole for a pin.
- **Observed (S6, S7).** The head and thread sides are two features, one on each half of
  the part, made one after the other; the second is lined up with the first by picking its
  circular edge.
- **Decision.** AnvilCAD's Fastener Boss is the thread side: the boss with a hole that
  takes a thread-forming screw or a heat-set insert. The head side (the matching boss on
  the other half, with its clearance hole and counterbore) and pin bosses are later
  slices; see "Scope".

## The boss

- **Observed (S2).** The thread-side boss is set by its height, its diameter, the draft
  angle of the boss, the diameter of the inside hole, the depth of the inside hole and the
  draft angle of the inside hole, together with a step (a step diameter, a step height and
  a step draft).
- **Observed (S2).** The diameter is the diameter at the *top* of the boss, not the
  bottom, so that the tops of the head and thread bosses meet.
- **Inferred (S2).** The draft makes the boss wider at its base, as a moulded boss is
  drafted to come out of its mould: the top keeps its diameter and the sides lean out
  towards the face the boss stands on.
- **Decision.** The boss is its half-section turned about the boss's axis, so every face is
  exact: the side is a cone (a cylinder with no draft), the top a flat ring and the hole a
  cylinder or cone with a flat floor.
  - Boss: radius `D/2` at the top, height `H`, and `D/2 + H tan(draft)` at the base.
  - Hole: radius `d/2` at the top, depth `h` from the top, and `d/2 - h tan(hole draft)`
    at its flat floor.
- **Decision.** The hole's draft narrows it going in, for the same reason the boss widens.
  It defaults to 0: an insert's hole should be straight (N2), and the user can add draft
  for a moulded screw boss.
- **Decision.** The hole depth is either a depth from the top, or *to the base*: down to the
  face the boss stands on, leaving that face whole. A depth deeper than the boss carries on
  into the part below it, and may break through, which is how a screw boss is opened from
  outside.
- **Not implemented.** The step (S2). It is for the head side, whose step sits in the
  thread side's hole; it is a later slice with the head side.

## Height

- **Observed (S2).** The height is either typed, or set by a *mating face*: the face the top
  of the boss is to meet. With a mating face the height follows that face when it moves.
  The mating face need not touch the boss.
- **Observed (S2).** A *clearance* can be set for the height: a gap left between the boss
  and the mating face (between the two bosses, for a head and thread pair).
- **Decision.** AnvilCAD's height is either *Height* (a typed height) or *Up to face* (a
  plane or flat face, and a gap). With Up to face each boss's height is the distance along
  its own axis from its base to the plane, less the gap. The top of each boss is flat
  whether or not the face leans.
- **Decision.** The face is a plane or flat face, picked like an extrude's Up To Surface
  target. A boss that cannot reach it is an error that says so (see "Errors").

## Fins (gussets)

- **Observed (S1).** A boss can have any number of fins, 0 for none. The first fin's
  direction is picked; the rest are spaced equally round the boss. With two fins *Equally
  spaced* puts them 180° apart, or a second direction can be picked, for a boss in a corner
  (S4).
- **Observed (S1).** A fin is set by its length (measured from the boss's centre), its
  width (its thickness at its base, before draft), its height, its draft angle, and a
  chamfer at its outer top corner (a distance and an angle).
- **Decision.** Fins are a later slice; see "Scope".

## Sizes

- **Observed (S1).** SOLIDWORKS keeps sets of values as *favourites*. It does not size a
  boss from a fastener table.
- **Decision.** AnvilCAD fills a boss's dimensions from a fastener size, as its Hole feature
  does, and then lets the user type over any of them. The feature stores every dimension
  itself; the size is kept only so the editor can show it and refill from it. Typing over
  a dimension marks the size "(custom)".
- **Decision.** A boss is sized for one of two fastenings:
  - **Screw**, a thread-forming screw cut straight into the plastic. Sizes come from the
    Hole feature's fastener table (`hole::ISO_METRIC`, `hole::ANSI_INCH`), so there is one
    fastener table, not two:
    - hole: the tap drill diameter, down to the base;
    - boss diameter: 2.5 times the nominal diameter.

    The right pilot hole for a thread-forming screw depends on the screw's thread form and
    the plastic, which the screw maker gives. The tap drill is a starting point, and the
    editor says so.
  - **Heat-set insert**, a brass insert pressed in hot. Sizes come from the insert table
    below (N1):
    - hole: the insert's hole diameter, as deep as the insert is long plus 1 mm (N1, N2);
    - boss diameter: the hole diameter plus twice the minimum wall (N1).
- **Decision.** A new boss is an M3 heat-set insert boss 10 mm high with a 0.5° draft. M3
  inserts are the commonest in printed and moulded enclosures, and half a degree is a usual
  minimum draft for a moulded boss. A 3D-printed part can set the draft to 0.

### Insert table (N1)

All values in millimetres. `L` is the insert's length, `D1` its outside diameter, `D2`
the hole diameter and `W` the minimum wall round the hole. The boss diameter is
`D2 + 2W` and the hole depth `L + 1`. N1 lists several lengths for some sizes; the table
holds its standard (longest) insert for each thread.

| Thread | L | D1 | D2 (hole) | W | Boss Ø | Hole depth |
|---|---|---|---|---|---|---|
| M2 | 3.0 | 3.6 | 3.2 | 1.3 | 5.8 | 4.0 |
| M2.5 | 4.0 | 4.6 | 4.0 | 1.6 | 7.2 | 5.0 |
| M3 | 5.7 | 4.6 | 4.0 | 1.6 | 7.2 | 6.7 |
| M4 | 8.1 | 6.3 | 5.7 | 2.1 | 9.9 | 9.1 |
| M5 | 9.5 | 7.1 | 6.5 | 2.6 | 11.7 | 10.5 |
| M6 | 12.7 | 8.7 | 8.1 | 3.3 | 14.7 | 13.7 |
| M8 | 12.7 | 10.2 | 9.7 | 4.5 | 18.7 | 13.7 |
| M10 | 12.7 | 12.6 | 12.0 | 6.0 | 24.0 | 13.7 |
| #4-40 | 5.7 | 4.6 | 4.0 | 1.6 | 7.2 | 6.7 |
| #6-32 | 7.1 | 5.4 | 4.8 | 1.8 | 8.4 | 8.1 |
| #8-32 | 8.2 | 6.3 | 5.7 | 2.1 | 9.9 | 9.2 |
| #10-24 | 9.5 | 7.1 | 6.5 | 2.6 | 11.7 | 10.5 |
| 1/4-20 | 12.7 | 8.7 | 8.1 | 3.3 | 14.7 | 13.7 |
| 5/16-18 | 12.7 | 10.2 | 9.7 | 4.5 | 18.7 | 13.7 |
| 3/8-16 | 12.7 | 12.5 | 12.0 | 6.0 | 24.0 | 13.7 |

- **Observed (N1).** These are for CNC Kitchen's inserts in 3D-printed thermoplastics.
  Other makers' inserts and moulded parts can want a different hole; N3 suggests a boss
  two to three times the insert diameter and a hole the insert length plus two pitches
  deep, which is close to N1 for most sizes.
- **Inferred.** The values are dimensions published for anyone designing parts for these
  inserts, which is what they are used for here.

## Errors

A boss that cannot be made is a rebuild error on the feature, in plain words, never a
panic. Later features still rebuild. The errors are:

- a sketch with no free points, or a sketch that failed or is missing;
- no body to add the boss to;
- a diameter, height or hole depth that is not more than 0;
- a draft angle outside 0° to 45°, or a hole draft that closes the hole before its floor;
- a hole as wide as the boss's top, or wider;
- for Up to face: no face picked; a face that is parallel to the boss's axis; a face that is
  behind the boss's base, or nearer than the gap, so the boss does not reach it (the
  message gives the distance it found);
- a boss that does not touch the part: its point is off the part, so the boss would float
  as a separate body.

## Testable statements

1. An M3 insert boss, 10 mm high, draft 0, on a 40 x 40 x 20 block: the block's volume
   grows by `pi * 3.6^2 * 10 - pi * 2^2 * 6.7` and its top is at 30 mm.
2. The same with a 0.5° draft: the boss is a frustum with top radius 3.6 and base radius
   `3.6 + 10 tan 0.5°`.
3. A hole drafted 1° from 4 mm across at the top narrows to `2 - h tan 1°` in radius at its
   floor.
4. Up to a plane 25 mm above the block's top with a 0.5 mm gap gives a 24.5 mm boss.
5. A plane behind the base, or a gap larger than the distance, is the "does not reach"
   error. A plane parallel to the axis is its own error.
6. A boss whose point is off the block is the "does not touch the part" error.
7. Every face of a boss is exact: the part stays on the exact kernel.
8. Four points place four bosses; saving, reopening and undo keep them.

## Scope

- **Slice 1 (this change, part of #65).** The thread-side boss: placement at sketch
  points, height or up to face with a gap, boss draft, the inner hole with its depth (or to
  the base) and draft, screw and insert sizes, the feature tree, editing, save and reopen,
  undo, and the errors above.
- **Later slices.**
  - Fins (gussets), with their length, width, height, draft and chamfer, equally spaced or
    with a second direction for a corner boss (S1, S4).
  - The head side on the other half: a boss with a clearance hole and counterbore from the
    Hole feature's fastener table, lined up with a thread-side boss, and the step that
    locates one boss in the other (S2, S6, S7).
  - Pin bosses (S3).

## Unknown or not covered

1. The letters A to I in S2 label pictures that were not seen; which dimension each
   picture shows was read from the caption order only.
2. Whether SOLIDWORKS measures the hole depth from the top of the boss or from its base
   (S2 does not say). AnvilCAD measures from the top.
3. How the step is shaped on the thread side (S2 lists a step diameter, height and draft
   for it, but does not say whether it is a recess or a raised ring).
4. The default values SOLIDWORKS fills in, and the default feature name.
5. How a boss on a curved face meets that face (S1).
6. The API and the `.sldprt` storage of the feature.
