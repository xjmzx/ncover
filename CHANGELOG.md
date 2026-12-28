# Changelog

All notable changes to **n.cover**. Versions follow [semver](https://semver.org).

The version here is n.cover's. The `xcolor` CLI in this repository keeps its
own, upstream-derived version (0.6.x) — see `make version`.

There is a sibling at [`macos-node/ncover`](https://github.com/macos-node/ncover):
a native SwiftUI app with the same name and purpose, sharing no code and free
to diverge. Its version numbers are independent of these.

## [Unreleased]

## [0.10.0] — 2026-12-28

### Added
- **+ Border**: a square border, 1–200 px wide (20 to start) in its own
  well's colour, drawn **over** the edges of the canvas. The picture keeps
  its size and place and its outer edge is covered; the canvas does not grow.
  It is a step like the others: it stacks, undoes, and goes into Save PNG,
  Save SVG and Overwrite. A narrower border on top of a wider one makes a
  double border.

### Fixed
- **The Convert confirm counts what will be written.** It used to count every
  PNG ("Replace 8 covers" for a run that wrote 6), because a PNG with
  transparent areas is only found out by decoding it. Run now checks the
  files first, off the UI thread (Stop stops it), asks "Convert 6 label
  images in the library?" and says how many will be refused. When none can be
  converted it says so instead of asking.
- **Convert has no size.** Its size dropdown is hidden, and the line under
  the recipe reads "→ JPEG, same size" instead of "→ 600×600 PNG".
- **The library confirm names what it touches**: label images under the Label
  art scope, images under a list, covers otherwise.
- **List… opens where the last list was loaded from**, remembered between
  launches (`list_dir` in `data.json`).

### For the macOS sibling
- **Convert's count and its size control are wrong there too** (its plan, F5).
  Test to port: `the_convert_confirm_counts_what_the_run_will_write`
  (`ncover/src/writeback.rs`). The tally asks the write-back's own dry
  question per file, so the two cannot disagree.
- **Built here first, not on the Mac yet: Border.** The backlog had left open
  whether the canvas grows or the art shrinks; the decision is neither, it is
  an overlay. The shape: an operation with a `width` in canvas pixels and a
  colour; opaque, covering every pixel nearer than `width` to an edge, alpha
  inside untouched, a solid fill from half the canvas up. Its vector form is
  one even-odd `<path>`, so it never blocks SVG export.
- **Tests to port, by name**:
  `a_border_covers_the_edges_and_leaves_the_inside_alone`
  (`ncover/src/composition.rs`) and `a_border_is_the_same_in_the_svg`
  (`ncover/src/vector.rs`, exact agreement with librsvg).
- **Still to port from earlier releases**, checked against the Mac's 1.2.0:
  Clear canvas (0.9.0), the 2026-11-24 icon (0.8.0), Fit at 75% / 50%
  (0.5.2), and Dry run as its own button with Files / Last run (0.4.0).
  `docs/backlog.md` here opens with one table of what each app has.

## [0.9.0] — 2026-11-24

### Added
- **Blank is a choice of White or Clear.** The Blank button opens a menu:
  **White** is the canvas it always was; **Clear** is a fully transparent
  one. On Clear only what you build is in the file — squares, type, masks —
  and **+ Background fills behind all of it at once**, where on White it has
  nothing transparent to fill until a mask or a Fit margin makes room. Save
  PNG keeps the transparency; Save SVG writes no ground at all (White writes
  a white `<rect>`). Invert has nothing to invert on an empty Clear canvas,
  since it changes colour, not transparency.

### Changed
- **The release notes are this file.** The workflow publishes the tag's own
  CHANGELOG section above the install text, so a release says what it built,
  and the Wayland note no longer claims there is no Wayland screen pick
  (there has been one, through the portal, since 2026-10-01).

### For the macOS sibling
- **Built here first, not on the Mac yet: Clear.** A divergence until the
  Mac follows; `docs/macos-parity-plan.md` here and `docs/gtk-parity-plan.md`
  there both list it. The shape: the blank source gains a *clear* flag; its
  raster is all-transparent and its vector form is nothing (where White's is
  a white `<rect>`); it is still a vector source, so `vectorRefusal` stays
  nil. Everything else is unchanged.
- **Tests to port, by name** (`ncover/src/vector.rs`):
  `a_clear_canvas_is_transparent_and_writes_no_ground` (every pixel
  transparent; no `<rect>` in the SVG; square + type + rounded mask on it
  agree with librsvg) and `background_on_a_clear_canvas_fills_behind_what_is_built`
  (a Background on Clear is the ground everywhere, the square stays on top,
  the SVG agrees exactly; and on White the same step changes no pixel).

## [0.8.0] — 2026-11-24

### Added
- **A new app icon**, from the 2026-11-24 master: the "n" on `#00AEFF` inside
  a dotted ring with crosshair ticks. The plain (rounded) export, cropped to
  the Linux 89% fill as before.
- **Type** (parity plan phase 5, from the macOS sibling): `+ Type` sets
  words on the canvas in any installed font, over what is already there.
  Size and position are fractions of the canvas, so type scales with the
  output; the size slider is logarithmic from 2% to 200% and reads out in
  percent and pixels. Tracking, line height (for more than one line; Enter
  starts a new one, nothing wraps), and nine places plus Across / Down. While
  the last step is type, the controls edit it live, and they follow undo.
  A font that is not installed says so rather than being substituted
  silently.
  - **Saved as SVG, type is outlines** (`fill-rule="nonzero"` paths), never
    `<text font-family>`. One layout (`layout_text`) feeds both the raster
    and the vector side; read back through librsvg the SVG matches the
    raster to a mean difference of 0.17 / 255, with no pixel further apart
    than an antialiased rim. A Blank canvas with type and a disc saves as SVG.
  - Drawn through Pango / Cairo (the new `pangocairo` dependency) with
    greyscale antialiasing and no metric hinting, and composited as coverage
    in straight alpha, so a letter's edge keeps its colour through a mask.
- **Colour wells**, as the macOS sibling's: a swatch that opens the system
  colour chooser, linked to a palette button whose popover holds the current
  pick, recent colours and the pinned palettes. Choosing from either sets the
  well only; it is not a pick and does not reorder the history.
  - In Edit: Type, Square, + Background, and the mask fills (Colour, and a
    Gradient's Rim and Corner) each have one.
  - In Batch: Colour (a Colour disc, or Pad's Colour bars), and Rim and
    Corner for a Gradient disc, shown only when the recipe uses them.

### Changed
- **Fills no longer take the last pick implicitly.** The mask's Colour and
  Gradient, + Background and Batch's colour fills used the current and
  previous picks; they now read their wells, which start where the Mac's do
  (Colour, Corner and Background white; Rim black). To use a colour you just
  picked, choose Current from the well's palettes. **Square is no longer
  always black**: its well starts black.

### For the macOS sibling
- **Type and the colour wells came FROM the Mac** (its `TextRender.swift`,
  `TextTests`, `PaletteWell`). Nothing to port; the Mac's
  `docs/gtk-parity-plan.md` line "GTK's phases 2, 3 and 5 are these, still
  unbuilt there" is now stale: phases 2 and 3 shipped in 0.6.0, phase 5 here.
- **Where GTK's type differs, on purpose:** no alignment field (lines centre
  on the block, as the Mac's do); the raster layer is coverage only, so no
  premultiplied colour is divided back out; and since GTK's document is a
  stack of steps, `+ Type` adds a step and the controls edit the LAST step
  live, where the Mac has one live type block.
- **Where GTK's wells differ:** Batch also has Rim and Corner wells, because
  GTK's Batch keeps a Gradient disc and the Mac's has only Transparent /
  White / Colour. The palette button is a drawn 2×2 swatch glyph (no stock
  GNOME icon says "swatches").
- **The icon art changed again on 2026-11-24** (dotted ring, crosshair
  ticks). The Mac takes the rounded `ncover.svg` master as its `icon.svg`
  and regenerates `ncover.icns` with `make icon`; it is still on the
  2026-11-22 art.

## [0.7.0] — 2026-11-22

### Added
- **Convert**, a sixth Batch framing: a PNG becomes a JPEG (quality 92) of
  the same pixels, `cover.png` → `cover.jpg`, for ndisc's `ncover:convert`
  lines (a list run of Convert takes exactly those). Anything not a PNG is
  left alone and counted as such. A PNG with transparent areas is refused,
  not flattened: JPEG has no alpha, and a background is the editor's or
  Pad's job. Only the files a run will write claim an output name, so a
  `cover.jpg` left alone never blocks the `cover.png` beside it. Ported from
  the macOS sibling (1.1.0), which built it first.
- **Convert into the library**, which the Mac does not offer yet: the JPEG
  is written beside the PNG, the PNG is kept in the originals folder under
  its own name and removed from the library, and the confirm says to
  rescan in ndisc after. Refused when the library already has the `.jpg`.
  Its `swap` line in `ncover-log.tsv` carries an **11th column, the library
  file removed**; only Convert's lines have it, so every other line stays
  as before and an older reader skips a Convert line instead of misreading
  it. Put back returns the PNG to its name and removes the JPEG. A log
  format shared with the Mac, which follows in the same wave.

### Fixed
- **A file in the scope's own root is named by itself.** Over `_labels`,
  every logo was captioned `_labels` in the grid and the Files list; now
  `Peak Oil.png`. A file in a subfolder keeps its folder path, and a list
  line's name still wins over both. The Mac fixed this first (1.1.1).

## [0.6.0] — 2026-11-20

### Fixed
- The `.deb` now depends on `librsvg2-common`, the SVG loader GTK reads
  SVG files with. Opening an SVG, writing it sharp and Save SVG's own
  checks all need it; Ubuntu desktops have it, a minimal install may not.

### Added
- **Mask shapes.** A Mask row above the fill buttons: **Disc**, **Rounded**
  (a square with rounded corners) or **Chamfer** (corners cut), with an
  amount for the last two — a percent of half the side, so Rounded at 100%
  is the disc. Alpha / White / Colour / Gradient then apply that shape. One
  routine draws every shape from its signed distance (ported from the
  macOS sibling), so the antialiased rim and the gradient work alike for
  all three; the disc is unchanged to the pixel.
- **Mask fit: Canvas or Artwork.** Artwork fits the mask to the square
  around what is drawn at that point, so a disc over an inset logo is a
  disc of the logo, not of the canvas.
- **Save SVG…** beside Save PNG: the composition as SVG, every step a
  vector — the source as a nested `<svg>` (its own paths untouched), a
  mask as a clipPath with its fill clipped to the shape's inverse, Invert
  as a colour matrix, a square as a rect, a background as a rect drawn
  first. On only when every step has a vector form; when off, its tooltip
  says why ("the source is a bitmap", or "step 3, Rounded with a gradient,
  has no vector form: a gradient only follows a disc"). A Blank canvas is
  a vector source too. Tests rasterise the exported SVG with librsvg and
  hold it to the screen's render.
- **Template**, a toggle beside the framing buttons: the image is placed
  and shown as a faint ghost, but not drawn and never written. Build over
  it and save the build, as SVG too, even when the image is a PNG or JPEG.
  Toggling keeps the placement; undo puts it back.
- **SVG sources are written sharp.** Save and Overwrite redraw an SVG
  through librsvg at the size it is placed, instead of resampling the
  1024 px raster it was opened at, so an enlarged SVG keeps clean edges.
  The preview keeps the cached raster, so dragging stays fast.

## [0.5.2] — 2026-11-20

### Added
- **75% and 50%** beside Fit in the editor: the whole image at three
  quarters or half of the canvas, centred, with a margin round it. Then
  + Background fills the margin and Overwrite writes it at the canvas size
  (area-averaged, so a shrunk logo stays crisp). For label art that runs
  to the edge.

## [0.5.1] — 2026-11-20

### Added
- **Type a colour.** The HEX / RGB / HSL readout under the swatch is now a
  field: type `#FFFFFF`, `#fff`, `rgb(255, 255, 255)`, `255 255 255`,
  `hsl(0, 0%, 100%)` or a basic name (white, black, grey, red, green,
  blue, yellow, cyan, magenta, orange) and press Enter. It becomes the
  current colour and joins History, as a pick does; anything else turns
  the field red. The app's own HEX and RGB text reads back exactly.
- **Basics**, a built-in strip after History: white, three greys, black,
  and the RGB primaries and secondaries. Always there, one click each, and
  never exported with your palettes. White for a label's background, say.

## [0.5.0] — 2026-11-20

### Added
- **A Label art scope**, a fourth button (a tag) beside folder · list ·
  disc: ndisc's `_labels` folder under the library root, read from
  published.json, one image per record label. The name filter steps aside
  there (label files are not `cover.*`) and comes back when you leave.
  Until ndisc has created `_labels` the scope says so and Run stays off.
  Every other walk now skips a folder named `_labels`, reserved for label
  art suite-wide (SUITE.md), so a library-wide Folder run never takes the
  logos for covers.

- **Batch can write into the library, keeping the originals.** A second
  Output, *Into the library*, beside *To a folder*, for Cap, Square and
  Pad: each cover is replaced where it is, in its own name and format, so
  ndisc still finds it. Its original is first copied whole into an
  originals folder you choose (remembered), at the same path as in the
  library, and every swap is logged there in `ncover-log.tsv`. The run asks
  first, and the Run button turns red while this output is on.
  - A cover whose original is already kept is refused, so a second run
    can never overwrite the first original.
  - The library always holds either the old file or the new one: the
    result is written beside it and renamed over it, and only once the
    original's copy is safe.
  - **Put back last run** restores the newest run's originals. A cover
    changed since that run is left as it is and named, with its original
    still kept.
  - The originals folder may not be the library, inside it, or above it.
  - Cover and Fit cannot go into the library: they write a PNG under
    another name.
  - Batch recounts afterwards, so the covers just fixed drop off the grid,
    and the run's results stay on screen.

  This is step 3 of the cover review loop, done until now by a desktop
  script.

### Changed
- **New app icon**, from the 2026-11-20 master.
- **Batch's column has the macOS sibling's four section titles**: What to
  run it over, Where the results go, The recipe, What it will touch.
- **Run says why it cannot go, in place.** Run and Dry run grey out, with
  the reason under them ("Choose an output folder.", an originals folder
  inside the library, a recipe that needs a colour), instead of a dialog
  when you press them.
- **Files are named by their own folder.** Under a folder scope every file
  was captioned with the scope folder's name; it now reads its folder
  under the scope ("Autechre/Amber"), and a cover in a disc subfolder
  keeps its release's name. The rule the macOS sibling already follows.

### Fixed
- **The name filter dropped every file a list names that does not contain
  "cover".** The filter (default "cover") narrows a walk of a folder, and
  it was applied to a list's named files too. Release covers are all
  `cover.*`, which hid it; ndisc's label list names files like
  `tectonic.label.jpg`, and every line was dropped. A named file is now
  taken whatever the filter says. Checked on ndisc 0.8.0's real label
  export: Square takes 5 logos and Cap 14, and the dry run agrees.
- **A list naming several files in one folder took only the last.** The
  list scope kept one named file per folder, so a folder of label logos
  with a line per label ran over one logo. Every file a line names is
  taken now, each under its own line's name, and a missing one is counted
  by itself. A folder named by several lines is one root, called by its
  own name; a line naming the folder alone still takes all of it. Present
  since the list scope (0.4.0).
- **A Batch file outside the scope's folder could be written over itself.**
  A file found outside the folder the output mirrors (possible with a
  published manifest whose release folders sit outside its library root)
  fell back to its absolute path, and an absolute path joined onto the
  output folder is the source itself. Such a file is now refused with the
  reason. Every file's place is its whole path under that folder, so two
  releases with the same title under two artists never share one.
- The `.deb` declared GTK 4.10 or newer, but since 0.4.0 the app needs 4.12
  (the Batch grid). It now requires `libgtk-4-1 (>= 4.12)`, so apt refuses
  the install on 4.10 or 4.11 instead of the app failing to start.

## [0.4.0] — 2026-11-19

### Removed
- **Preview, its twelve-thumbnail sheet and the four automatic samples.** The
  grid replaces all three: it is always current and shows every file.

### Changed
- **The Quick start is a page of its own**, behind the ⓘ button that now
  sits with Edit · Batch · Palettes. It was a small card at the top of the
  colours column; it is now a centred page of four cards (Edit, Batch,
  Colours & palettes, Formats & limits), rewritten for what the app does
  today, with the samples buttons and a "Show this page when n.cover
  starts" box under them.
- **Batch's Scope is three icon buttons** (folder · list · disc), of equal
  width, instead of a dropdown. Each says what it takes in its tooltip. The
  disc only appears when ndisc has exported a published manifest.
- **Monochrome accents.** The chosen button in a switch (Edit · Batch ·
  Palettes · ⓘ, HEX / RGB / HSL, Batch's scope) is inverted, light with
  dark text, instead of a shade darker than the rest. The green buttons
  (Copy, Pick Color, Run, Start editing, New palette) are now light with
  dark text too. Colours come from the theme, so a light theme inverts the
  other way. Overwrite stays red.
- **The Picker page is now called Edit** (Edit · Batch · Palettes). It is
  the image editor; the colour picker is a column at its side.
- Builds against gtk4's `v4_12` feature (was `v4_10`): GTK 4.12 or newer.
- **Save and Overwrite shrink smoothly.** When the framing makes the source
  smaller, the written file is area-averaged (as Cap and Square are) instead
  of keeping the nearest pixel, so fine type and halftones survive. The
  on-screen preview is unchanged. Save is now also on for a framed image
  with no build steps.

### Added
- **Pad**, a fifth batch framing: square without cropping. A non-square
  image sits in the middle of a square of its longer side, and the bars are
  filled with the **edge colour** (each bar the average of the image edge
  beside it, transparency included, so a transparent PNG logo gets
  transparent bars), white, black or your picked colour. Then as Square:
  shrunk if larger than the size, the file's format kept (JPEG stays JPEG),
  square images left alone, and the same `ncover:square` list lines, since
  cropping or padding is your call per run. For covers with art or type to
  the edge, and for label logos. The grid lists the least square first
  ("600 × 538 → 600 × 600 · 62 px added top and bottom").
- **+ Background**, a build step that puts the current colour BEHIND the
  picture: the bars Fit leaves, or a disc's transparent corners, become that
  colour, and soft edges blend into it. The canvas comes out opaque, so an
  off-square JPEG cover can be made square without cropping (Fit, pick a
  colour from the cover, + Background, Overwrite). Undo takes it back like
  any step.
- **Batch scope "From a list…"**: a text file with one release folder per
  line, such as ndisc's Export list from Local covers vs Blossom. Where a
  line names its cover file, only that file is taken, so a release's back
  or inlay is never touched. Its "Artist — Title" names the release in the
  Files list, and the output mirrors the folders under their common parent.
  A hand-made list of folders works too.
- **The framing picks the lines.** When the list carries ndisc's actions
  column, Cap takes only the lines marked `ncover:cap` and Square only
  those marked `ncover:square`. The survey line counts the rest without
  touching them ("not in this run: 112 need a new source · 24 to review …").
- **Batch shows every file it would touch, as a grid.** The right side of
  the Batch page is a live grid that follows the scope and the framing, with
  no button to press: under Cover and Fit every file, in run order, as the
  run would write it; under Cap and Square only the files the run would
  change, the most cropped (Square) or largest (Cap) first. Thumbnails render
  through the run's own function, and only for the cells on screen, so a
  whole library scrolls. **Before** flips the grid to the files as they are
  now; **Open folder** shows the selected cover in the file manager.
- **The Files list is numbered and is the same list.** It sits under the
  controls on the left and holds exactly the grid's files, in the grid's
  order, under the grid's numbers, each with its size change in words
  ("600 × 533 → 533 × 533 · 67 px off the sides (11%)"). Selecting a file
  in either scrolls the other to it.
- **Overwrite works on JPEG covers**, keeping them JPEG (quality 92) under
  their own name, and it no longer needs a build step: framing alone is
  enough, so a cover Batch flagged can be squared by hand from the grid.
  The confirm says what it will write (the original's size, and "600 ×
  600, JPEG at quality 92"). A result with transparent areas is refused for a JPEG
  rather than flattened onto a colour nobody chose. The file is written
  beside the original and renamed over it, so a failed write leaves the
  original whole.
- **Batch recounts after an Overwrite.** Going back to Batch rereads the
  files: the grid, the counts and the Run button follow, so a cover you
  have squared in Edit drops off Square's list.
- **Double-click a file in the grid or the Files list to open it in Edit.**
  The grid's files become Edit's browse list, so ← and → step through
  them in the grid's order ("41 / 241 · cover.jpg"). Enter does the same.
- **Batch is a page of its own**, beside Edit and Palettes. Its controls
  and the Files list sit in a column on the left, and the grid or the last
  run's results fill the rest of the window. The colours a Colour or
  Gradient disc will use show beside the recipe.
- **The Edit page's side columns can be hidden** from the header: the
  colours column (left) and the Source / Result rail (right). Each remembers
  its state.
- **Square**, a fourth batch framing. It crops a non-square image to a
  square of its shorter side, taken from the centre, then shrinks it to the
  size if it is still larger (area averaging, as Cap). It keeps the file's
  name and format (JPEG stays JPEG at quality 92) and writes nothing for an
  image that is already square. The Run button, the grid and the dry run
  say how many it would change ("Run (247 of 247 to square)").

## [0.3.0] — 2026-11-13

### Added
- **Batch says what it will touch before it touches anything.** As soon as
  there is a scope, a line reads e.g. "37 images in 35 releases · 9 releases
  matched nothing", with a Files list underneath naming each release from
  ndisc's manifest ("Artist — Title") and the files it contributes. It
  follows the name filter as you type. The Run button reads "Run (37
  files)", from the same walk the run itself does.
- **Batch samples itself.** The first four outputs render automatically
  under the controls and re-render when the scope, filter, size, framing,
  disc or picked colours change, through the same renderer a run writes
  from. Preview still renders twelve.

- **Cap**, a third batch framing for tidying a library's covers. It shrinks
  only images larger than the chosen size, so their longer side becomes that
  size. It keeps each image's shape (no crop, no padding) and its format
  (JPEG stays JPEG at quality 92, PNG stays PNG), and writes nothing at all
  for an image already within the cap. The survey line and the Run button
  say how many it would change ("Run (245 of 2377 to shrink)"), the samples
  show the first ones that change, and the Dry run lists exactly those.
  Shrinking averages every source pixel by how much of it each output pixel
  covers, with alpha premultiplied, instead of keeping the nearest one, so
  halftones and fine type do not break up. WebP and GIF over the cap are
  refused with the reason rather than converted.

- Batch has its own size picker, bound to the canvas size above the image.
  Batch used to read only that one, which is hidden until an image is open,
  so with nothing open the size (and Cap's limit) was stuck at 400.

### Fixed
- **Two covers in one release overwrote each other.** Every batch output is
  a PNG named after its source, so a release holding both `cover.jpg` and
  `cover.png` wrote two files to one `cover.png`, and the second replaced
  the first. A dry run could not show it, since each file renders fine on
  its own. Output names are now planned for the whole run: sources that
  would share a name keep their extension in it (`cover-jpg.png`,
  `cover-png.png`), and everything else keeps the plain name it always had.
  The survey line says when this happens. 14 releases in the published
  catalogue were affected. Present since batch was added.

### Changed
- A recipe that cannot work yet (Colour with no colour picked) is now said
  in place, under the controls, rather than only as a dialog when you press
  a button.
- The image column scrolls, so an open Batch section no longer pushes the
  window past the bottom of the screen.
- Preview and sample captions show the release folder and the file name on
  two lines. Across a library every file is `cover.png`, and the old single
  line cut off the part that told them apart.

## [0.2.0] — 2026-11-13

### Added
- **Undo and redo** for the artwork: header buttons, Ctrl+Z, and Ctrl+Shift+Z
  or Ctrl+Y. Every edit is a step: build steps, Reset, Fit / Cover / Centre /
  1:1, and a canvas size change (undoing it puts the size picker back too).
  A drag is one step however long it is, and a run of wheel zooms is one
  step until you pause. Opening another image starts a new history. Ctrl+Z
  in a text field still undoes the typing, not the canvas.
- **Preview backdrop**: Checker, Grey, Black, White, or the current colour,
  shown behind the canvas and the Result thumbnail so transparency can be
  judged against what the artwork will sit on. It is never written to the
  file, and undo leaves it alone, because it is a viewing condition rather
  than part of the picture.

### Fixed
- **Changing the canvas size with an image open crashed the app.** The size
  handler borrowed the placement mutably and immutably in one statement
  (`RefCell already borrowed`), and the panic aborted the process from inside
  the GTK callback. Present since the GUI was renamed to n.cover, so in 0.1.0
  and 0.1.1.

### Changed
- The editor's document is now a value: a source plus an ordered list of
  steps (`composition.rs`), rendered by one function. The preview, Save and
  Overwrite all read that render, and every edit goes through one `mutate`.
  Nothing about the app's behaviour or pixels changes. This is the groundwork
  for undo and SVG export.
- `main.rs` split into modules: `color`, `palette`, `samples`, `raster`,
  `batch`, `svg`, `composition`. The UI stays in `main.rs`.

## [0.1.1] — 2026-10-01

### Fixed
- Screen pick on Wayland. The `xcolor` CLI reads pixels from the X root
  window, which a Wayland session's XWayland refuses, so *Pick* did nothing
  useful there. On Wayland the app now asks the desktop to do the pick
  (the Screenshot portal's `PickColor`); X11 sessions still use `xcolor`.

## [0.1.0] — 2026-09-23

First tagged release. The app has existed for some time; this is the point it
became installable from a release rather than only from source.

### Added
- Pick any colour on screen via the bundled `xcolor` CLI — HEX / RGB / HSL,
  copied to the clipboard — with recent colours collecting into a History
  palette.
- Palettes: import `.gpl` / `.json`, export to GPL / CSS / JSON, named
  swatches, and up to three pinned to the Picker.
- Open PNG / SVG / JPEG / WebP, or browse a folder with the arrow keys. Click
  any pixel to pick it; build a palette from an image (quantised) or from an
  SVG's *declared* colours.
- Place a source on a square canvas (200–1000 px) with drag, zoom, snapping
  and a grid.
- Build: blank canvas, Invert, centred squares, and a disc / label mask with
  alpha, white, colour or gradient corners — the steps stack.
- Batch the same recipe over a folder or an ndisc-published discography, with
  a Preview contact sheet and a dry run. It never writes over the source.
- Save as PNG, or overwrite the original PNG in place.

[Unreleased]: https://github.com/xjmzx/ncover/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/xjmzx/ncover/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/xjmzx/ncover/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/xjmzx/ncover/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/xjmzx/ncover/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/xjmzx/ncover/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/xjmzx/ncover/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/xjmzx/ncover/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/xjmzx/ncover/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/xjmzx/ncover/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/xjmzx/ncover/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/xjmzx/ncover/releases/tag/v0.2.0
[0.1.1]: https://github.com/xjmzx/ncover/releases/tag/v0.1.1
[0.1.0]: https://github.com/xjmzx/ncover/releases/tag/v0.1.0
