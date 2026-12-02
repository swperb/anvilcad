# Lips and grooves

What AnvilCAD's Lip and Groove feature does. A lip is a thin wall standing up from the rim
of one half of a case; a groove is the step cut into the rim of the other half that the lip
sits in, so the two halves line up and close the seam. SOLIDWORKS users know the pair as the
Lip/Groove fastening feature, so AnvilCAD follows its published behaviour where that makes
sense and uses its own name.

This specification was written before the implementation, to be implemented from. The
implementation is in `crates/anvil-model/src/lip_groove.rs` (the feature and building it),
`crates/anvil-model/src/rebuild.rs` (calling it) and `crates/anvil-app/src/app.rs`
(command and editor). It is landed in slices; see "Scope" at the end.

## How this was studied

- **Inputs.** Only published information was used: Dassault's public online help for
  SOLIDWORKS 2014, 2019 and 2025 (the Lip/Groove PropertyManager and the fastening
  features overview). No SOLIDWORKS software, installer, library or file was downloaded,
  installed, run or analysed, and no SOLIDWORKS licence was accepted on the machine used.
  No sample part was opened.
- **Retrieval.** The help site renders its articles with JavaScript. Each article was
  fetched over HTTPS with a browser user agent and its text read from the page's embedded
  `__NEXT_DATA__` JSON (`props.pageProps.helpContentData.helpText`), with HTML stripped by
  a script run with `python3 -I`. The page name was found from the links inside the
  fastening features overview. The text was paraphrased; none of it is copied into this
  repository. The help's pictures, which label the dimensions with letters, were not seen;
  only the captions were read.
- **REA.** REA (the `third_party/rea` submodule at `3fc0075`) was used for its research
  method: each finding is marked **Observed** (stated in a cited source), **Inferred**
  (our reasoning from the sources), **Decision** (AnvilCAD's own choice where the sources
  are silent) or **Unknown**, and every observation cites its source. REA's analysis tools
  were not run: they inspect artifacts, and the only lawful inputs for this behaviour are
  prose documents (see [INTEROPERABILITY.md](../../INTEROPERABILITY.md)). The `.sldprt`
  storage of the feature and its API were not studied.

## Sources

Base A is `https://help.solidworks.com/<version>/English/SolidWorks/sldworks/`. All were
read on 2026-12-01.

| # | Topic | URL | Version |
|---|---|---|---|
| L1 | Lip/Groove PropertyManager | A + `HIDD_DVE_LIP_AND_GROOVE.htm` | 2025 |
| L2 | Lip/Groove PropertyManager | A + `HIDD_DVE_LIP_AND_GROOVE.htm` | 2019 |
| L3 | Lip/Groove PropertyManager | A + `HIDD_DVE_LIP_AND_GROOVE.htm` | 2014 |
| L4 | Fastening features overview | A + `c_Fastening_Features_Overview.htm` | 2025 |

L1, L2 and L3 say the same in the parts read here; L3 has no dimension letters in its
groove and lip sections.

## The feature

- **Observed (L4).** A lip and groove lines up two plastic parts, mates them and holds
  them together. It works on multibody parts and in assemblies.
- **Observed (L1).** One feature makes a lip, a groove, or both. For each, a body is
  picked (the groove body and the lip body); a direction may be picked, and when every
  picked face is flat and they share a normal the direction is square to them.
- **Observed (L1).** A groove removes material; a lip adds it. Each is placed by picking
  faces (the rim the lip stands on or the groove is cut into) and edges of those faces:
  the inner or the outer edges, where the material is added or removed. Both lists can
  take tangent faces and edges along with them.
- **Observed (L1).** The option pictures are captioned "groove with material removed from
  the inner edge" and "lip with material added to the inner edge".
- **Inferred (L1).** A groove is a step along the picked edge of the rim, not a slot in
  the middle of it, and a lip is a wall standing on the rim along the picked edge. With
  both at the inner edge, the lip on one half drops into the step on the other.
- **Decision.** AnvilCAD's Lip and Groove feature makes one of the two, a lip or a groove,
  on one or more flat rim faces of the part, at their inner or outer edge. Each half of a
  case gets its own feature with the same numbers (see "Sizes"), whether the halves are
  two parts or two bodies of one part. Making both in one feature, across two bodies, is a
  later slice.
- **Decision.** The lip stands out of the rim, along the face's outward normal; the groove
  goes into the material, against it. No direction is picked: a flat rim face gives it.
  Curved rims and a picked direction are later slices.
- **Decision.** The command, Lip and Groove, is on a Fastening menu in the Modify group of
  the command bar. With a flat face selected it starts a lip on that face; otherwise the
  rim faces are clicked in the editor, which also switches between lip and groove. A new
  feature switched to a groove is named as one.
- **Decision.** The inner edge is the face's largest inner boundary (the opening of a
  shell, not a screw hole through the rim); the outer edge is its outer boundary. A face
  with no inner boundary has no inner edge.

## Sizes

- **Observed (L1).** A groove alone is set by its width, its height and its draft angle; a
  lip alone by its height, its width and its draft angle.
- **Observed (L1).** With both, the parameters are the groove width, the spacing between
  lip and groove, the groove draft, an upper gap between lip and groove, the lip height,
  the lip width, the lip draft and a gap between lip and groove. *Link matched values*
  makes the lip draft equal the groove draft, and the groove width equal the lip width
  plus the spacing.
- **Decision.** A lip and a groove are both set by the lip's size and two clearances, so
  the two halves are given the same four numbers and always fit:
  - **Width** `w`: the lip's width across the rim, measured from the edge.
  - **Height** `h`: how far the lip stands up from the rim.
  - **Clearance** `c`: the spacing beside the lip; the groove is `w + c` wide.
  - **Gap** `g`: the gap above the lip; the groove is `h + g` deep.

  A lip is a band `w` wide and `h` high; a groove is a band `w + c` wide and `h + g` deep.
  The editor shows both sizes, so the groove's can be read off without working it out.
- **Decision.** A new lip or groove is 1.2 mm wide and 2 mm high with 0.2 mm clearance and
  a 0.2 mm gap. That is about half a common 2 to 3 mm enclosure wall, with a fit that
  slides together off a 3D printer; a moulded part can take less clearance.
- **Decision.** The band follows its edge exactly: straight edges move square to
  themselves and round edges change radius. Where two straight edges meet at a corner the
  band's far side meets at a sharp corner, as a shell's wall does. Every face of a lip or
  groove on lines and arcs is exact.
- **Not implemented.** Draft angles (L1). With draft the lip's sides lean in and the
  groove's out, which needs the far side and the edge side treated apart (see *Maintain
  existing wall faces*, L1). A later slice.

## Other options

- **Observed (L1).** *Jump gaps* lets the lip and groove run past geometry that meets the
  rim, such as ribs joining the walls.
- **Observed (L1).** *Maintain existing wall faces* keeps a drafted wall's face running up
  to the top of the lip instead of adding a face.
- **Observed (L1).** Favourites keep sets of values for reuse.
- **Decision.** None of these are in the first slice. A rim with ribs running into it is
  still made: the band follows the face's own boundary, ribs and all.

## Errors

A lip or groove that cannot be made is a rebuild error on the feature, in plain words,
never a panic. Later features still rebuild. The errors are:

- no face picked; a picked face that is gone or is not flat;
- a width or height that is not more than 0, or a clearance or gap less than 0;
- inner edge picked on a face that has no inner boundary;
- a band wider than the rim, which would run off the face (the message gives the width
  asked for);
- an edge that the band cannot follow (an ellipse or spline), or a band so wide that a
  round edge would shrink away.

## Testable statements

1. On a 60 x 40 x 20 box shelled to 2.5 mm with its top open (a 55 x 35 opening), a lip
   1.2 wide and 2 high at the inner edge adds `2 * (57.4 * 37.4 - 55 * 35)`: the area
   between the opening and the opening grown by `w`, times `h`.
2. A groove on the same rim with 0.2 clearance and gap removes
   `2.2 * (57.8 * 37.8 - 55 * 35)`.
3. At the outer edge the band is the area between the outline and the outline shrunk by
   the width, times the height.
4. The lip's top is `h` above the rim; the groove's floor is `h + g` below it.
5. A width as wide as the rim is the "wider than the rim" error; inner edge on a face with
   no hole is its own error; a missing face is its own error.
6. Every face of a lip or groove on lines and arcs is exact: the part stays on the exact
   kernel.
7. Saving, reopening and undo keep the feature.

## Scope

- **Slice 1 (this change, part of #64).** A lip or a groove on flat rim faces at the inner
  or outer edge, from width, height, clearance and gap; the feature tree, editing, save and
  reopen, undo and the errors above.
- **Later slices.**
  - Both in one feature, on two bodies of a multibody part (L1 Body/Part Selection).
  - Draft angles, and *Maintain existing wall faces* (L1).
  - Curved rims, a picked direction and tangent propagation (L1).
  - *Jump gaps* (L1).

## Unknown or not covered

1. What the "gap between lip and groove" (the last of L1's both-sides parameters) measures;
   the picture was not seen. It may be the gap between the two rims.
2. Whether SOLIDWORKS's groove height is measured from the rim or includes the upper gap
   when made alone.
3. The default values SOLIDWORKS fills in, and the default feature name.
4. How SOLIDWORKS turns the band at a sharp corner (mitred or rounded).
5. The API and the `.sldprt` storage of the feature.
