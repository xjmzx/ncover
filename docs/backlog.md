# Backlog

Planned work that is agreed in outline but not started. Each entry says why,
what, and what is still open. Remove an entry when it ships (the CHANGELOG
takes over from there).

## Both apps at a glance (checked against both codebases 2026-12-28)

This app at 0.10.0; the macOS sibling at 1.2.0. Its
own list is `docs/gtk-parity-plan.md` there. Details are in the sections below.

| Item | GTK | macOS |
|---|---|---|
| Dimension filters in Batch | open, next | open |
| Square crop at the image's own size, in Edit | open | open |
| Desaturate / greyscale | open | open |
| Library confirm counts transparent PNGs Convert will refuse | fixed in 0.10.0 | open (F5) |
| Convert still shows the canvas size, and says it writes a PNG | fixed in 0.10.0 | open (F5) |
| Cover / Fit read as "every file needs work" | open | open |
| Remember the last list's folder | 0.10.0 | macOS's open panel may do it; check there |
| The "Job" question | open | its control is already labelled Job |
| Clear canvas | 0.9.0 | open (G2) |
| Border | 0.10.0 | open (G3) |
| Border as a Batch job | undecided | undecided |
| Dry run as its own button; Files / Last run | 0.4.0 | open (F2, F3) |
| Fit at 75% / 50% | 0.5.2 | open (F10) |
| 2026-11-24 icon | 0.8.0 | open (G1) |

## The cover review loop (planned 2026-11-13)

The items below fit together into one loop for keeping a library's covers in
shape. Each app answers only what it alone knows. The apps share plain files,
never a database.

1. **ndisc**: Local covers vs Blossom, then Export list.
2. **ncover**: From a list…, filtered to the problem at hand (non-square,
   oversized, undersized). Then Square or Cap, or replace a file by hand
   via Open folder.
3. **ncover**: write the results into the library, keeping the originals.
4. **ndisc**: scan library, check again, upload, publish.

Built: all four steps. ndisc's export (0.7.6), and in ncover the list
scope, Square, Pad, the review grid (0.4.0) and the library write-back
(0.6.0), and Convert (0.7.0). Next: the dimension filters.

## Label art: the same loop, for label images (noted 2026-11-20)

**Where it stands (2026-12-28).** Built on every side but one. ndisc exports
one line per flagged label file; both n.cover apps read those lists, have a
Label art scope over `<library root>/_labels`, and write into the library
keeping the originals. Convert has been run over `_labels` for real
(2026-11-23).

**Still to do:** ndisc's stage 3d, uploading a label's local file and pointing
the label at it (its `docs/backlog.md`). Nothing is left to build here. A real
Square / Pad run from a label export, rechecked in ndisc afterwards, is not
recorded anywhere yet.

**Decided 2026-11-20 (by the user): labels stay list lines.** No Labels
section and no Covers / Labels filter in Batch. ndisc decides which labels
need work (it knows what is published) and exports them as their own list;
ncover acts on plain files. Covers and labels never meet in one run because
they are two exports. Considered and set aside: a Covers / Labels filter
(nothing to separate while the exports are separate) and a Labels section
pointed at the label art folder (Batch's folder scope already does that,
without knowing what needs work).

Optional polish, not agreed, if the list lines ever feel anonymous: name
a one-folder list in the readout ("Label list · tjmzx-labels"); suggest
Pad over Square for logos (a centre crop can cut a logo's type); say "for 5
labels" rather than "in 1 folder".

## Next build: notes from the first real Convert (2026-11-23)

From the user, after converting `_labels` into the library (6 written, 2
refused for transparency; log and originals checked). Fixes first, then
features.

**Fixed in 0.10.0:** the library confirm's count, Convert's readout and size
dropdown, and the last list's folder. Still open:

- **Cover and Fit offer to run every file**, "Run (320 files)", when 276 of
  the 319 label images are already 600 × 600 and the recipe says 600 px.
  They are framings, not tidying jobs, so they write every file by design;
  but it reads as "320 need work". Either say so in the survey line ("every
  file is rewritten as a square PNG, including the 276 already 600 px"),
  or let them skip a file already square at the canvas size.

**The "Job" question.** The dropdown labelled with its current value
("Cover") holds two kinds of thing: framings (Cover, Fit) that write a new
square PNG for every file, and jobs (Cap, Square, Pad, Convert) that tidy
only the files that need it. Convert was missed at first because nothing
says it is there. Options: rename the row ("Job"), split it into two, or
group the entries with a separator. Not decided.

**Why nothing finds the small labels (checked 2026-11-23).** Every job
filters only one way. Cap finds images *over* the size and never enlarges;
Square and Pad find images that are *not square*. Over `_labels` today all
319 readable images are square and none is over 600, so all four find
nothing — while 43 are under 600, 9 of them under 400 (Censor Records and
UIQ at 120, Werk Discs at 150, Play It Again Sam, Science and ~scape at
200, Believers Roast at 250, Accidental at 300, Tabernacle at 390; 10-30
Uproar and ECM are 400). That is exactly the planned **long side under N
px** filter below, and it is the next feature. Note what it is for:
finding them, not fixing them. Enlarging invents no detail, so the remedy
for a 120 px logo is a better source (ndisc already flags these as
`low-res<400` and gives them the `resource` action). The filter should
make that list easy to see and hand back, maybe as its own Export.

**Features, later**

- **Border as a Batch job?** Edit has **+ Border** (2026-12-28), drawn over
  the canvas edges. Whether Batch should offer it too is not decided.
- **Desaturate / greyscale**, if feasible: an `Operation` in the
  composition (so it has its vector form via an SVG colour matrix, as
  Invert does), and perhaps a Batch job. Fits the monochrome-by-default
  rule for new sites.

## Dimension filters and the Files list

**Built 2026-11-19:** the `From a list…` scope, reading ndisc's Export list
(folder · cover file · artist — title · disk WxH · published WxH · format ·
kinds · actions, tab-separated, `-` = empty). The framing picks the lines
(`ncover:cap`, `ncover:square`), only the named cover file is taken, and the
survey counts the lines left out. **Convert** followed in 0.7.0; since ndisc
0.10.5 (2026-11-27) PNG is no longer flagged and the export writes no
`ncover:convert` lines, so Convert is now a job chosen by hand (a list
exported before that still works). Still to build:

- **Filters** beside the name filter, for a folder or the manifest scope:
  non-square by more than X%, long side over N px, long side under N px.
  They join the walk's selection, not a separate pass, so the survey line,
  the Files list, the samples and the Run count all agree with them.

## Square: what is left (planned 2026-11-13)

**Why.** Every reader shows a cover in a square. nview, nplay and the glmps
grids and lists fill the square and crop the long side evenly at both ends
(`object-cover`). The glmps release page shows the whole image inside a
square frame with bars (`object-contain`). So a non-square cover is never
broken, but its edges are trimmed in most places. That only matters where art
or type runs to the edge, or where a scan includes a CD case hinge strip or a
scanner border. It is a per-cover judgement, not a library-wide rule.

At the time of writing, of ~2,000 covers in the published discography, 476
are within 2% of square, 127 are 2–10% off and 125 are more than 10% off,
almost all wider than tall. Many of those are CD front inserts at about
600×535. Those numbers are why this is "a select few", not a batch over
everything.

**Built 2026-11-19:** the `Square` batch framing and the list scope that
chooses "a select few". Still to build:

- **A draggable square crop in the editor** for a single image, saved in
  the original format. A centre crop is wrong for some covers. For example,
  a CD insert with the hinge strip down one side needs the crop taken from
  the other side. **Partly possible today:** Cover, drag to choose the crop,
  then Overwrite keeps the format. But the result is one of the five canvas
  sizes (200–1000), so a 600×535 insert is enlarged to 600 or shrunk to 400.
  What is missing is a crop at the image's own size (535×535).

**Open.**

- Whether `Square` should refuse an image beyond some limit (say 25% off),
  where a centre crop would remove a large part of the art, or only warn in
  the dry run.

**Workflow it slots into.** Dry run, then run *Into the library*, which
keeps the originals (the Cap runs of 2026-11-13 did the same by hand with
`swap-covers.py`). In ndisc,
"Local covers vs Blossom" then offers the squared covers for upload. They are
changed since publishing but not a larger copy of the same shape, so they
will not be pre-ticked and need ticking by hand.
