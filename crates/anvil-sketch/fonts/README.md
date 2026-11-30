# Bundled sketch fonts

The sketch Text entity (`crates/anvil-sketch/src/text.rs`) ships with two fonts, built
into the program so that a part using them opens on any machine. See
`docs/re/sketch-entities.md`, "Text", for how they are used.

| Name in AnvilCAD | File | Kind | Licence | Source |
|---|---|---|---|---|
| Source Sans 3 | `SourceSans3-Regular.otf` | Outline (CFF, cubic curves) | SIL Open Font License 1.1, Reserved Font Name "Source": [`SourceSans3-OFL.md`](SourceSans3-OFL.md) | Adobe, <https://github.com/adobe-fonts/source-sans>, `release` branch, `OTF/SourceSans3-Regular.otf`, commit `87b37a2d` |
| Hershey Sans | `hershey-sans.jhf` | Single line (stroke) | Hershey font use restriction: [`HERSHEY-LICENSE.txt`](HERSHEY-LICENSE.txt) | `futural.jhf` from <https://github.com/kamalmostafa/hershey-fonts>, commit `1356bf2f` |

Why these two:

- **Source Sans 3** is a clean, highly legible sans serif, the kind engineers use for
  labels, and it is open-licensed (OFL). Its outlines are cubic Bézier curves in a CFF
  table, so each glyph becomes exact cubic spans in a sketch profile with no
  approximation. Adobe's static fonts have their overlapping contours removed, so every
  glyph is a set of clean, non-crossing loops, which a profile needs. It covers Latin,
  Greek and Cyrillic.
- **Hershey Sans** is the classic single-stroke font used for engraving and pen plotting
  since the 1960s. A single-line font is what an engraving cutter follows: AnvilCAD
  sweeps a round tool of the stroke width along each stroke to make the profile that is
  cut. The Hershey distribution may be used for any purpose with its acknowledgement,
  which `HERSHEY-LICENSE.txt` carries. It covers printable ASCII.

Both files are shipped unmodified. The OFL lets the font be bundled with software as
long as the licence travels with it and the font is not sold on its own; it does not
apply to the documents or parts made with it.
