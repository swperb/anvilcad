# Snap hooks

What AnvilCAD's Snap Hook feature does. A snap hook is a springy cantilever arm standing
on one half of a case, with a hook at its free end. As the halves are pushed together the
arm bends back over a catch on the other half and springs into place behind it. It is how
lids and battery covers of plastic enclosures are held without screws. SOLIDWORKS users
know the equivalent as the snap hook, one of its "fastening features" (see
[fastening-features.md](fastening-features.md) for the others), so AnvilCAD follows its
published behaviour where that makes sense and uses its own name.

This specification was written before the implementation, to be implemented from. The
implementation is in `crates/anvil-model/src/snap_hook.rs` (the feature, its section and
the strain check), `crates/anvil-model/src/rebuild.rs` (calling it) and
`crates/anvil-app/src/app.rs` (command and editor). It is landed in slices; see "Scope" at
the end.

## How this was studied

- **Inputs.** Only published information was used:
  - Dassault's public online help for SOLIDWORKS 2025: the Snap Hook and Snap Hook Groove
    PropertyManagers and the fastening features overview;
  - Bayer MaterialScience's published design guide "Snap-Fit Joints for Plastics" (B1
    below), for the strain at the root of the arm and the strain a plastic can take.

  No SOLIDWORKS software, installer, library or file was downloaded, installed, run or
  analysed, and no SOLIDWORKS licence was accepted on the machine used. No sample part was
  opened.
- **Retrieval.** The help site renders its articles with JavaScript. Each article was
  fetched over HTTPS with a browser user agent and its text read from the page's embedded
  `__NEXT_DATA__` JSON (`props.pageProps.helpContentData.helpText`), with HTML stripped by
  a script run with `python3 -I`. The groove page is named `HIDD_DVE_SNAP_GROOVE`, not
  `..._SNAP_HOOK_GROOVE`; the 2019, 2022 and 2024 versions of it were found too and not
  compared in detail. The design guide's text was read with `pdftotext`; its Table 1 is a
  picture, so its equations were taken from the worked examples that quote them and
  checked against beam theory (see "Strain at the root"). The text was paraphrased; none of
  it is copied into this repository. The help's pictures, which label the hook dimensions
  A to H, were not seen; only the captions were read.
- **REA.** REA (the `third_party/rea` submodule at `3fc0075`) was used for its research
  method: each finding is marked **Observed** (stated in a cited source), **Derived**
  (worked out from an observation), **Inferred** (our reasoning from the sources),
  **Decision** (AnvilCAD's own choice where the sources are silent) or **Unknown**, and
  every observation cites its source. REA's analysis tools were not run: they inspect
  artifacts, and the only lawful inputs for this behaviour are prose documents (see
  [INTEROPERABILITY.md](../../INTEROPERABILITY.md)). The `.sldprt` storage of the feature
  and its API were not studied.

## Sources

Base A is `https://help.solidworks.com/2025/English/SolidWorks/sldworks/`. All were read on
2026-12-06.

| # | Topic | URL | Version |
|---|---|---|---|
| H1 | Snap Hook PropertyManager | A + `HIDD_DVE_SNAP_HOOK.htm` | 2025 |
| H2 | Snap Hook Groove PropertyManager | A + `HIDD_DVE_SNAP_GROOVE.htm` | 2025 |
| H3 | Fastening features overview | A + `c_Fastening_Features_Overview.htm` | 2025 |
| B1 | Bayer MaterialScience, "Snap-Fit Joints for Plastics: A Design Guide" (2005), sections B (cantilever snap joints), Table 2 and calculation example I | `https://fab.cba.mit.edu/classes/S62.12/people/vernelle.noel/Plastic_Snap_fit_design.pdf` (a course copy of the publisher's guide) | not Dassault |

## The feature

- **Observed (H1, H3).** A snap hook is one feature. A snap hook groove is a second
  feature, made on the mating body after the hook and sized from it (H2).
- **Observed (H1).** The hook is placed at a point picked on an edge or face, which becomes
  a point in a 3D sketch and can be dimensioned; or a point drawn beforehand in a sketch is
  picked, for an exact place. The point is the centre of the leading edge of the hook's
  base.
- **Observed (H1).** A *vertical direction* (the way the arm stands) and a *hook direction*
  (the way the hook points) are each set by picking a face, edge or axis, and each can be
  reversed.
- **Observed (H1).** With a face picked for the position, a mating face for the hook's body
  can be picked too, which moves the hook's body onto that face.
- **Decision.** AnvilCAD places snap hooks like its Hole and Fastener Boss features: a
  snap hook uses an ordinary sketch on a flat face or plane, and puts one hook at each of
  the sketch's free points (points that are not the origin and belong to no line, arc or
  circle). The arm stands square to the sketch plane, on the side its normal points to (out
  of the material, for a sketch on a face); *Reverse direction* flips it. One feature
  places any number of hooks of one size pointing the same way.
- **Decision.** The hook direction is an angle in the sketch plane, measured from the
  sketch's X axis towards its Y axis. Hooks that point different ways are separate
  features, or a mirror or circular pattern of one.
- **Inferred (H1).** "The leading edge of the hook's base" is the edge of the arm's root on
  the side the hook points to.
- **Decision.** The sketch point is the middle of the root's leading edge: the arm's face
  on the hook side starts there, the arm runs back from it by its root thickness, and it is
  centred across its width on the point.
- **Decision.** The Snap Hook command is on a Fastening menu in the Modify group of the
  command bar, with Fastener Boss, so the bar still fits a 1280-point window. It works
  like Fastener Boss: with a sketch that has
  points selected or open, it uses that sketch; with a flat face selected, it makes a
  sketch on that face with one point where the face was clicked (or at its middle). With a
  click it points the hook along whichever of the sketch's axes runs most nearly from the
  middle of the face to the click, so a hook clicked near a face's edge points out over that
  edge. *Edit positions* opens the sketch. The mating-face option is not offered: the
  sketch point says where the hook stands.

## The hook

- **Observed (H1).** The hook is set by: the depth at the top of the hook (A), the hook
  height (B), the hook lip height (C), the body height (D), the depth at the base of the
  hook (E), the hook overhang (F), the total width (G) and the top draft angle (H).
- **Observed (H1).** The body height is the height from the placement point to the bottom
  of the hook lip. It is typed, or set by picking a mating face for the hook's bottom, when
  it is worked out from that face.
- **Inferred (H1).** A and E are the arm's thickness at its tip and at its root, so the arm
  can taper, as B1 recommends (see below). F is how far the hook sticks out beyond the arm.
  H is the slope of the top of the hook, the ramp that pushes the arm back as the halves
  close.
- **Observed (B1).** A cantilever's thickness is best tapered linearly from the root to
  half that at the hook. That evens out the strain along the arm and allows over 60% more
  deflection than an arm of constant thickness.
- **Observed (B1).** The hook has an angle of inclination on the side it goes in (30° in
  the worked example) and a second angle on the side it comes out. A joint meant to come
  apart has a retaining angle below 90°; at 90° it does not come apart.
- **Decision.** AnvilCAD's snap hook is set by the numbers a designer works with:
  - **Length** `L`: from the base of the arm to the underside of the hook, the arm's
    springing length (H1's body height).
  - **Root thickness** `t0` and **tip thickness** `t1`: the arm's thickness in the hook
    direction at its base and at the hook. The arm's face on the hook side is straight; its
    back face slopes from `t0` to `t1`.
  - **Width** `b`: across the arm, constant.
  - **Overhang** `y`: how far the hook sticks out beyond the arm's face. It is the
    undercut, the distance the arm must bend back to pass the catch.
  - **Insertion angle** `α`: the slope of the hook's ramp, from the direction the hook goes
    in (the arm's axis). Smaller is easier to push in.
  - **Retention angle** `β`: the slope of the hook's underside from the arm's axis. At 90°
    the underside is square to the arm and holds for good; below 90° the hook can be pulled
    out again.
  - **Lip height** `c`: a flat on the hook's outer face between the underside and the
    ramp, so the hook's tip is not a knife edge (H1's hook lip height).
- **Decision.** The hook's section, in the plane of the arm's axis (up, `v`) and the hook
  direction (out, `u`), with the sketch point at the origin, is the polygon
  1. `(0, 0)` — the root's leading edge;
  2. `(0, L)` — up the arm's hook-side face to the underside of the hook;
  3. `(y, L + y cot β)` — out along the underside;
  4. `(y, L + y cot β + c)` — up the lip;
  5. `(0, T)` with `T = L + y cot β + c + y cot α` — in along the ramp;
  6. `(-t1, T)` — across the top of the arm;
  7. `(-t1, L)` — down the back of the hook;
  8. `(-t0, 0)` — down the arm's sloping back face to the root;

  extruded `b/2` each side of the point. Every face is a plane, so the hook is exact.
- **Decision.** A new hook is 12 mm long, 1.6 mm thick at the root and 0.8 mm at the hook,
  5 mm wide, with a 1 mm overhang, a 30° insertion angle, a 90° retention angle and a
  0.5 mm lip. The taper is B1's half thickness, the angles are B1's example and a permanent
  catch, and its root strain is about 1%: well inside ABS, PLA and polycarbonate, printed or
  moulded.
- **Not implemented.** The top draft angle as SOLIDWORKS defines it (H1, H) beyond the
  insertion angle, a mating face for the body height (H1), and a fillet at the root (B1
  recommends one; see "Strain at the root").

## Strain at the root

- **Observed (B1).** Bending the arm by the undercut strains its outer fibre most at the
  root. The design equations put the deflection in terms of that strain: `y = k ε L² / h`,
  with `h` the root thickness and `k` set by the arm's shape. B1's worked example for an arm
  tapering to half its thickness uses `k = 1.09`.
- **Derived.** From beam theory, for a rectangular arm whose thickness falls linearly from
  `t0` to `t1` (ratio `r = t1/t0`), with a point load at its tip:
  - the root strain is `ε = 6 P L / (E b t0²)`;
  - the tip deflection is `y = (12 P / (E b)) ∫ (L - x)² / t(x)³ dx` over the arm;
  - so `k = 2 / (1 - r)³ · (-ln r - 2 (1 - r) + (1 - r²) / 2)`, and `k = 2/3` when `r = 1`.

  `r = 1/2` gives `k = 1.0904`, B1's 1.09, and `r = 1` gives 0.667, the textbook value for
  an arm of constant thickness. AnvilCAD reports `ε = y t0 / (k L²)`.
- **Observed (B1).** B1's worked example, a polycarbonate arm 19 mm long tapering to half,
  2.4 mm undercut and 3.28 mm thick at the root, is sized for a strain of 2%.
- **Observed (B1).** For a single, brief snap, a partly crystalline plastic may be strained
  almost to its yield point and an amorphous one to about 70% of its yield strain. For a
  joint taken apart and put together often, about 60% of the single-snap value should be
  used. A glass-filled plastic with no distinct yield point may take about half its
  elongation at break.
- **Observed (B1).** Stress gathers at a sharp root; a root radius of about half the
  thickness cuts it, and the radius should never be below 0.38 mm.
- **Decision.** The limit is the part's material's yield strain, its yield strength over
  its Young's modulus, both from AnvilCAD's material library. The library does not say
  whether a plastic is amorphous or partly crystalline, and its modulus is the tensile
  modulus, which is higher than the secant modulus at the strains a snap reaches, so the
  yield strain is lower than the figures B1 gives for its own grades (B1 puts
  polycarbonate's single-snap limit at 4%; the library's yield strain is 2.6%). Using it
  errs on the safe side.
- **Decision.** The editor shows the root strain, the limit and their ratio, and says, in
  plain words:
  - up to 60% of the limit: fine for a hook that is opened and closed often;
  - 60% to 100%: fine for one snap, but likely to tire if opened often;
  - over 100%: likely to break or take a set, with what to change (a longer arm, a thinner
    root or a smaller overhang);
  - with no material set, or one whose yield strength or modulus is unknown: the strain
    alone, and that setting the part's material checks it.

  The strain is not a rebuild error: the geometry is sound, and the designer decides.
- **Decision.** The strain does not include stress gathering at the root. The editor notes
  that the root should be filleted; a fillet on the root edges is left to the Fillet
  feature until the hook makes its own.

## Errors

A hook that cannot be made is a rebuild error on the feature, in plain words, never a
panic. Later features still rebuild. The errors are:

- a sketch with no free points, or a sketch that failed or is missing;
- no body to stand the hook on;
- a length, root thickness, tip thickness, width or overhang that is not more than 0, or a
  lip height less than 0;
- a tip thicker than the root;
- an insertion angle not more than 0° and less than 90°, or a retention angle not more than
  0° and up to 90°;
- a hook that does not touch the part: its point is off the part, so the hook would float
  as a separate body.

## Testable statements

1. A hook with `L = 12`, `t0 = 1.6`, `t1 = 0.8`, `b = 5`, `y = 1`, `α = 30°`, `β = 90°`,
   `c = 0.5` on a block adds `b` times the area of the section polygon above.
2. The hook's top is `L + c + y cot α` above the face it stands on, its tip is `y` beyond
   the point in the hook direction, and its back is `t0` behind it at the root.
3. `k = 2/3` for a constant arm and 1.0904 for one tapering to half; B1's example gives a
   strain of 2.00%.
4. A hook in ABS (40 MPa, 2.2 GPa: a yield strain of 1.82%) with the default size strains
   about 1.02%, 56% of the limit.
5. A tip thicker than the root, a zero width, an angle of 90° on the ramp, and a hook whose
   point is off the part are each their own error.
6. Every face of a hook is exact: the part stays on the exact kernel.
7. Saving, reopening and undo keep the feature.

## Scope

- **Slice 1 (this change, part of #63).** The hook: placement at sketch points, direction,
  length, root and tip thickness, width, overhang, insertion and retention angles and lip,
  the strain check against the part's material, the feature tree, editing, save and
  reopen, undo and the errors above.
- **Later slices.**
  - The catch on the mating part: a window or groove sized from a hook, with clearances
    round it, on another body or part (H2).
  - The mating face for the length (H1), and a root fillet made with the hook (B1).
  - The deflection and assembly forces (B1), which need the secant modulus and the
    friction between the two plastics; the library has neither.

## Unknown or not covered

1. The letters A to H in H1 and A to F in H2 label pictures that were not seen; which
   dimension each is was read from the caption wording only.
2. Whether SOLIDWORKS's top draft angle (H1, H) is the ramp's slope or a draft on the
   hook's top face.
3. Which way SOLIDWORKS's arm tapers (which face slopes), and whether it measures the
   overhang from the arm's root or its tip.
4. What H2's groove clearance, gap clearance and offsets measure.
5. The default values SOLIDWORKS fills in, and the default feature name.
6. The API and the `.sldprt` storage of the features.
