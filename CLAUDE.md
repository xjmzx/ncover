# ncover — notes for Claude

GTK4 desktop app for picking colours and building cover / label artwork. Rust ·
GTK4. The bundled `xcolor` CLI is X11-only; the app itself is not. See
[`README.md`](README.md) for the feature tour.

## There is a macOS sibling, and it is a different app

[`macos-node/ncover`](https://github.com/macos-node/ncover) is a native SwiftUI
app with the same name and the same purpose. It is **not a port of this one and
shares no code**, by decision: the two are expected to develop differently, and
a shared core is exactly the coupling that would prevent that.

What that means here: **do not grow a macOS story in this repo.** No `.app`
bundle target, no Cocoa branch, no `cfg(target_os = "macos")` UI path. Work for
the Mac belongs over there.

That this app *does* build and run on macOS (see the traps below) is still
useful, because it makes this repo the **oracle**. The Swift side ports tests
from here keeping their original names and expected pixel values, so wherever
both still claim to do the same thing, both must agree — and when the macOS app
diverges on purpose, it deletes the test rather than weakening it.

## Read SUITE.md first

[`../ndisc/SUITE.md`](https://github.com/xjmzx/ndisc/blob/main/SUITE.md) is
authoritative for anything shared across the suite — but **read it here knowing
that most of it does not apply**. This is the one app that is not Tauri, not
React, has no webview, no Nostr surface, no keyring and no database. What it
shares with the suite is the brand and colour language, and being a consumer of
what `ndisc` publishes.

That makes the usual reflex backwards here. A pattern proven in `ndisc` or
`ntree` — `tauri build`, `make dev`, design tokens as CSS variables, the
`cfg(debug_assertions)` dev/install split — has no equivalent in this repo, and
reaching for one will waste time.

## Build and verify

```
make gui                              # build target/release/ncover (the GTK4 app)
make install-gui PREFIX=$HOME/.local  # user install: ~/.local/bin + .desktop
make install-all                      # also installs the xcolor CLI, man page, icons
```

`make install-all` defaults to `PREFIX=/usr/local` and therefore wants root.
Pass `PREFIX=$HOME/.local` for a user install, as the rest of the suite does.

`make gui` and `cargo test -p ncover` are the cross-platform pair. The
`install-*` targets are not: they ship hicolor PNGs, a scalable SVG and a
`.desktop` file, none of which mean anything off Linux. There is no `.app`
bundle target, so a macOS build is run from `target/release/ncover`.

## The shape: a composition, not a pipeline

The open document is a **`Composition`** (`ncover/src/composition.rs`): a
source plus an ordered list of **`Operation`**s. `render_raster` folds the
list into a canvas, and that one render is what the preview draws.
`render_for_write` is its twin for Save / Overwrite: the same steps, except
that a shrinking `Place` is area-averaged (`area_resample`) and then placed
1:1, so a cover written back keeps its detail. Adding a capability means
adding an `Operation` case and its arm in BOTH, not threading new state
through the UI.

- **Every edit goes through `mutate`** in `build_image_view`: clone the
  current value, edit the copy, hand it over. It renders, and only a render
  that succeeded becomes the document. Anything that writes `doc` directly is
  a bug: the preview will not follow it, and once undo exists (a stack of
  these values) it will not be undoable.
- **`result` is a cache, not state.** It holds `render_raster(doc)` while the
  document has build steps, and only `mutate` writes it. With no steps the
  canvas draws the placed source live through Cairo instead, which keeps drag
  and zoom cheap.
- **The framing freezes once a step is added** (`has_build`), as it always
  has: the steps were judged against that framing. Reset (`clear_build`)
  unfreezes it. A size change rescales the framing and drops the steps
  (`set_canvas`).
- **Undo is `History`, two stacks of `Composition` values** (in
  `composition.rs`, with its own tests). `mutate(next, group)` records the
  document it replaces; `group` names a continuous gesture (`"drag"`,
  `"zoom"`), and edits in the same group less than `COALESCE` apart are one
  step. Drag-begin calls `break_group`, so two drags are two steps. A no-op
  edit (`prev == next`) records nothing. Opening an image calls
  `show_doc` and clears the history: a new document, not an edit.
- **`show_doc` puts a document on screen without recording it.** Undo and
  redo use it. It also moves the size picker and `canvas` to the document's
  size, setting `canvas` FIRST so the picker's handler sees no change and
  does not record a second edit.
- **Ctrl+Z is a bubble-phase `ShortcutController` on the window, not
  `set_accels_for_action`.** Application accels fire before the focused
  widget, so Ctrl+Z typed into the batch filter undid a canvas step instead
  of the typing. Bubbling lets a text field handle its own undo first.
- **The backdrop is preview-only and must stay that way.** `paint_backdrop`
  is called by the canvas and the Result thumbnail, never by a renderer, and
  it is not part of `Composition`, so undo leaves it alone. Anything that
  composites it into `render_raster` is a data bug: the backdrop exists to
  show what the transparent pixels will sit on, which only works if they stay
  transparent in the file.
- **Blank is White or Clear** (`Source::blank`, plus `Source::clear`).
  Both are vector sources with no file. White's raster is opaque white and
  its SVG form a white `<rect>`; Clear's raster is all-transparent and its
  SVG form is nothing. `set_image` tells them apart by the synthetic names
  `"blank"` / `"clear"` with no path. + Background on White changes no
  pixel until something is transparent; that is correct, and the reason
  Clear exists.
- **Do not hold a `RefCell` borrow across `mutate`.** Read the value into a
  local first (`let next = doc.borrow().clone();`), then call. The size
  handler used to write `*place.borrow_mut() = place.borrow()…` in one
  statement, and the right-hand side's borrow lives to the end of the
  statement: a panic that aborted the app on every size change.

The macOS sibling has the same shape (`Composition.swift`). That is a shared
idea, not shared code, and `docs/macos-parity-plan.md` is the plan for
porting further features across.

## Type (text.rs)

- **`layout_text` is the only place a line's position is decided.**
  `draw_text` draws its `PlacedLine`s through `pangocairo::show_layout_line`
  and `text_svg_path` traces the same lines with `layout_line_path`. That is
  why they agree; `type_svg_matches_the_raster_side` holds them to it through
  librsvg (mean 0.17 / 255 on 2026-11-24). Do not measure or place a line
  anywhere else.
- **No hinting, on purpose** (`text_context`): greyscale antialiasing, hint
  style none, hint metrics off, and unrounded glyph positions. Hinting snaps
  advances to whole pixels, so type would stop scaling linearly with the
  canvas and the SVG's outlines would sit fractionally off the screen's
  pixels. Subpixel AA is off because this layer's background is nothing at
  all, and it would leave coloured fringes on transparency.
- **The raster layer is coverage, not colour.** Lines are drawn opaque onto a
  transparent ARGB32 surface and only its alpha is read; the colour is the
  spec's, composited over the canvas in straight alpha. That sidesteps the
  premultiplied surface entirely, and a test checks every antialiased edge
  pixel over transparency still carries the exact colour.
- **Type is outlines in SVG, never `<text font-family>`.** A font reference
  renders differently, or not at all, without the font. `nonzero` winding,
  because that is what a counter is wound for.
- **Size and position are fractions of the canvas.** Size is the em
  (`set_absolute_size`), on a logarithmic slider from 2% to 200%. The range
  runs past 100% on purpose. A size change still drops the build, as it does
  for every step (`set_canvas`).
- **The block is measured first ascent to last descent**, not as n line
  heights, or a single line sits off-centre by the font's leading.
- **`font_is_available` asks fontconfig what it actually loaded.** Pango
  never fails to give *a* font. Generic families (`Sans`, `Serif`,
  `Monospace`) count as available: resolving one to a face is the point of
  them, not a substitution.
- **The Type controls edit the LAST step when it is type, and follow undo.**
  `show_doc` calls the `doc_shown` slot after every document it puts on
  screen; the Type section fills its controls from the last step there,
  under `type_syncing`, so setting a control from the document is not
  itself an edit. Edits from the controls go through `mutate` in the
  `"type"` group, so a burst of typing or a slider drag is one undo step.
- **Every colour a step uses comes from a `ColourWell`**, not from the last
  pick: Type, Square, Background, the mask's Colour / Rim / Corner, and
  Batch's Colour / Rim / Corner (which `recipe_now` reads, so they are in the
  grid's key; the ticker shows only the ones the recipe uses). A well is the
  Mac's PaletteWell: a `ColorDialogButton` (any colour) linked to a palette
  `MenuButton` (current pick, recent, pinned).
- **A colour well's choice is not a pick.** It sets the well and touches
  neither `current` nor the history, or choosing a colour you already had
  would reorder the list you chose it from. `set` stores the colour before
  moving the button, so a colour set from code (undo) does not fire
  `on_take` as if someone had chosen it.
- **The palette button's glyph is drawn, not a stock icon.** `color-select`
  is an eyedropper (it reads as "pick from the screen") and Yaru draws its
  colour and graphics icons as RGB circles or a picture frame.
- **The Type rows make the Edit page taller than a 749 px window** (a
  laptop at 1.25 text scaling). The image column already scrolls for Batch;
  it scrolls for this too. Keep placement on its own row: one row of six
  sliders squeezed every track down to its knob.

## Batch: the count is a promise

- **There is one walk, `walk_scope`** (`batch.rs`). `find_in_scope` (run,
  dry run, preview) and `survey_batch` (the "37 images in 35 releases" line
  and "Run (N files)") both read it. Do not walk a scope anywhere else: the
  number on the Run button is only true because the survey and the run
  cannot select different files. A test ties the two counts together.
- **The survey and the grid are driven by a 300 ms ticker, not by signal
  handlers.** Every input goes into a key (`scope_key`, and the plan key =
  scope key + `recipe_now()`), and a key that has held for one tick is
  applied. Adding an input to the recipe means making it part of the key;
  wiring a `connect_*` handler instead will miss the picked colours, which
  change in another part of the window and fire nothing here. Stale results
  are dropped by generation counters, so a slow walk never overwrites a
  newer one.
- **`recipe_now` / `scope_now` say why not as a string; `resolve_*` turn
  that into a dialog.** The ticker uses the silent pair. Never let the
  ticker show a dialog: it runs every 300 ms.
- The ticker does nothing while the Batch page is not on screen
  (`is_mapped`) or a run is in flight, which it reads from **Stop** being
  live: Run's own sensitivity is the ticker's output now (`why_not`, the
  checks Run makes, made ahead of time and shown in `l_why`), so it cannot
  also be the "running" flag.
- **A file's name in the grid and Files list is `Scope::name_for_file`**:
  the record for the nearest folder above it, else its folder under the
  scope, else (a file in the scope's own root) its own file name, so seven
  logos in `_labels` are seven names. The macOS `nameForFile`, ported; keep
  the two answering alike.
- **A list's named files are kept per line, its roots per folder**
  (`Scope::only: folder → Vec<file>`, `file_names` per file). Label art is
  many labels in one folder, so a map of one file per folder ran a whole
  label list over one logo, with the survey agreeing. A line naming only
  the folder still walks all of it. The Mac's parity plan carries this as
  F7, with the reasoning; label art reaches n.cover only as list lines.
- **Batch is a page of its own** (header switch Edit · Batch · Palettes · ⓘ Help, the Help page built by `build_help`; the `tips` setting now means "open on Help at launch"; the Edit page was "Picker" until 0.4.0, and the code still calls it `picker` / `view_pick`).
  It is still built inside `build_image_view`, because its size picker is
  bound to the canvas size, and handed out in `ImageView`. The right side is
  a `Stack` of the grid ("Files") and the last run's results.
- **Batch's scope state is a DropDown that is never shown** (`dd_scope`,
  0 folder · 1 list · 2 published): the code reads `selected()` and its
  notify. The visible control is three linked icon toggles that set it and
  follow it. Keep it that way, or every scope reader changes.
- **The grid and the numbered Files list are ONE model** (a
  `gio::ListStore` of `GridItem`s) under one `SingleSelection`, filled by
  `show_plan` from `plan_items`. That is why their numbers agree, and why
  under Cap / Square the grid's length is the Run button's count (the
  ignored `real_list_counts_agree_with_the_run` checks it against a real
  export). Never give either view a list of its own.
- **Batch → Edit goes through two slots**, because `build_batch` is built
  before the image view's browse list exists: `OpenInPicker` (filled by the
  image view: sets `browse`, shows the nav, calls `show_index`) and
  `ImageView::to_picker` (filled by `build_ui`: flips the page toggle). The
  grid's and list's `activate` (double-click / Enter) call it with the
  store's paths, so Edit browses exactly the grid.
- **An Overwrite, a run into the library and a Put back bump `written`**
  (an `Rc<Cell<u64>>` passed into `build_batch`), which is part of Batch's
  `scope_key`. After a library run or a Put back, `hold_results` keeps the
  Last run tab showing while the grid recounts behind it. The ticker idles
  while Batch is hidden, so the recount happens when you go back: the survey
  and plan rebuild and the grid re-renders from disk.
- **Grid thumbnails render lazily**: a cell asks for its file when first
  bound, `RENDER_WORKERS` threads render it through `review_one` (so
  `batch_render`, the run's function), and each plan is a generation, so
  workers of an older one stop. Do not render the whole plan up front: a
  whole-library Cover scope is ~2,400 renders at the full canvas size.
- **A Convert into the library is counted by decoding, before it asks**
  (`convert_tally`). The Run label counts PNGs from their names; whether one
  is transparent, and so refused, only its pixels say. The tally asks
  `WriteBack::one(.., dry)` for every file, the run's own question. Do not
  put the label's number back into that confirm.
- **Output names are planned for the whole run (`plan_dests`), never per
  file.** Every output is `.png`, so `batch_dest` alone maps `cover.jpg`
  and `cover.png` in one release to the same file, and the second write
  silently replaces the first. The dry run cannot catch that by rendering.
  `batch_one` takes the destination it is given; do not reintroduce a code
  path that derives it from the source alone.

- **Cap is not a framing onto a square, and it must not write what it does
  not change.** `Framing::Cap` returns `Ok(None)` from `batch_one` for a file
  within the cap, and keeps the source's name, extension and format
  (`plan_for`, `cap_format`). Its count (`plan_items`) and the run decide
  "within the cap" from the same `image_dims` header read and `cap_size`, and
  an ignored test checks that against the real catalogue. Keep it that way, or
  "Run (245 of 2377 to shrink)" stops being true.
- **Square follows Cap's rules** (`Framing::keeps_file`): same name and
  format, `Ok(None)` for a file already square, and its count
  (`plan_items`) and the run both ask `would_change`. Its crop is the
  centre of the long side; a cover that needs another crop is the editor's
  job, not Batch's.
- **A list scope is still one walk.** `Scope::list` turns each selected line
  into a walk root, and `Scope::only` makes a root contribute just the cover
  file the line names. The framing chooses the lines (`Framing::job` →
  `ncover:<job>`), so under a list the framing is part of `scope_key`.
- **`image_dims` parses PNG and JPEG headers by hand on purpose.**
  gdk-pixbuf's `file_info` reads far into a JPEG: 14 s for 2,400 covers
  against 0.1 s here. It falls back to `file_info` for anything else.
- **Shrinking uses `area_resample`, not `compose`.** `compose` samples the
  nearest pixel, which is right for a colour tool's enlargements and wrong for
  shrinking. Phase 2 of the parity plan moves `compose` onto it when shrinking;
  until then, Cover / Fit downscales are still nearest-pixel.

## Traps specific to this repo

- **The root crate is `xcolor`, not `ncover`.** This repo is a fork of the
  `xcolor` X11 picker, and the GUI is a workspace member under `ncover/`. A bare
  `cargo build --release` at the root builds the **CLI**, not the app; the app
  is `make gui`. The `[workspace] members = ["ncover"]` line in the root
  `Cargo.toml` is the thing to read before running any cargo command here.
- **X11 is the CLI, not the app — do not generalise one to the other.** The
  root `xcolor` crate links `xlib` and `xcb`, so *it* is X11 and therefore
  Linux only, with no Wayland path. The GTK4 app is neither: `make gui` is
  `cargo build -p ncover`, which never compiles the X11 crates at all. The app
  builds, tests (45 passing at the time) and runs on macOS **unmodified** against Homebrew
  `gtk4`, `gdk-pixbuf` and `librsvg` — verified 2026-09-22. This file used to
  claim the opposite; it was reasoning from the root crate.
- **The screen pick has two backends (2026-10-01).** On Wayland
  `pick_color()` goes through the Screenshot portal's `PickColor` (ashpd,
  `async-io`, driven by `glib::spawn_future_local`; a Linux-only target
  dependency so macOS still builds). `xcolor` cannot work there: rootless
  XWayland answers its root-window `GetImage` with BadMatch. On an X11
  session it still shells out to `xcolor`.
- **What macOS does lack is the screen pick.** Both backends are Linux
  only, so pick-from-anywhere is Linux only and any change near it
  has to be settled on the Linux box. The *in-app* eyedropper — click a pixel
  on a loaded image, feeding history and palettes identically — is plain
  gdk-pixbuf and works everywhere, so colour-from-artwork is fully functional
  off Linux.
- **Three writing modes with different safety.**
  - *Batch to a folder* never writes into its source (`guard_batch`).
  - *Batch into the library* (`writeback.rs`, Cap / Square / Pad / Convert)
    **never writes over its source without keeping the original.** Per file:
    the original is copied whole into the originals folder at the same
    relative path (temp name, synced, length checked, renamed into its slot),
    the result is written beside the source and renamed over it, then a
    `swap` line goes to `ncover-log.tsv` in the originals folder; if the log
    cannot be written the original goes straight back. A taken slot is
    refused, so a second run can never overwrite the first original.
    `guard_originals` refuses an originals folder that is the library, inside
    it, or above it. *Put back last run* (`undo_last`) restores the newest
    run not yet undone, skipping any library file whose size or mtime is not
    what the run wrote. Cover and Fit are refused: they write a PNG under
    another name, which would orphan ndisc's `cover_art_path`.
    **Convert is the one job that changes a name** (`cover.png` →
    `cover.jpg`): it writes the JPEG beside the PNG, removes the PNG, and its
    `swap` line carries an **11th column, the library file removed**. Only
    Convert's lines have it (agreed with the Mac, 2026-11-22), so Cap /
    Square / Pad lines stay ten columns, and a reader that predates the
    column skips a Convert line rather than putting PNG bytes back under the
    JPEG's name. Put back returns the original to that name and removes the
    JPEG. Both apps' readers match ten fields exactly, so **any change to the
    log format is a two-app wave**: the Mac's `WriteBack.swift` reads the
    same file.
  - *Overwrite* (Edit) replaces the original PNG or JPEG in place, in its
    own format (`overwrite_in_place`: JPEG at quality 92, refused when the
    result has transparency, written to a sibling temp file and renamed
    over), and keeps no copy. Framing alone enables it.

  The music library is one confirm away from both of the last two. Treat any
  change near the write path as touching user data, and keep the Batch grid
  and dry run working — they are the guard.
- **A file's place is its full path under the scope's root (`rel_under`),
  matched back to its plan by position.** Two releases with the same title
  under two artists are two places, for the output folder and the originals
  folder alike. A file that is not under the root is refused, never given a
  fallback: `out.join(absolute)` returns the absolute path, so the old
  `strip_prefix(..).unwrap_or(f)` would have written a folder run over the
  source itself.
- **It consumes `ndisc` output.** Batch can run a recipe over an ndisc-published
  discography, which makes it a downstream reader of the publish manifest. It
  publishes nothing itself and holds no keys.
- **Cover / Fit output is always PNG.** Not a preference — the disc / label
  mask needs an alpha channel. Cap, Square and Pad are the exception: they tidy a
  file, so they keep its format.
- **Upstream lineage is real.** Forked from `xcolor` and MIT-licensed;
  CLI-side changes may have an upstream counterpart worth checking rather than
  reinventing.

## Releasing

`make version V=x.y.z`, update `CHANGELOG.md`, commit, tag `vx.y.z`, push the
tag. **The CHANGELOG section IS the release notes**: the workflow publishes
the tag's `## [x.y.z]` section above the install text, and fails if there is
none. Give each release a **For the macOS sibling** subsection (what came
from the Mac, what was built here first, decisions, test names to port):
that is how the Mac app confirms what was built here. The workflow builds on **ubuntu-24.04** (GTK 4.14) — 22.04 ships GTK 4.6
and the GUI asks for gtk4's `v4_12` feature (the grid's `scroll_to`), so it
fails there at compile time.

**The build needs `libx11-xcb-dev`**, which is easy to miss because it is not
part of `libx11-dev`. The `xcb` crate's `xlib_xcb` feature links `-lX11-xcb`,
and without it the CLI fails at link time with `unable to find library
-lX11-xcb` after compiling cleanly. Its runtime counterpart `libx11-xcb1`
belongs in the package's `Depends`.

The `.deb` is staged with the Makefile's own `install-all DESTDIR=… PREFIX=/usr`
rather than a reimplementation, which is also why those targets skip the desktop
and icon cache updates when `DESTDIR` is set.

**`make version` bumps n.cover, not the root crate.** The root is `xcolor`
0.6.x, and its version means "which upstream xcolor this descends from" —
bumping it because the GUI changed would misstate the lineage.

## Not here

Machine-local paths, server addresses, credentials and per-box ops belong in a
machine-local `CLAUDE.md`, never in this file. **This repo is public.**
