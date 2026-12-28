# n.cover

<img align="right" width="180" src="https://raw.githubusercontent.com/xjmzx/ncover/main/extra/icons/ncover-512.png">

[![GitHub release](https://img.shields.io/github/v/release/xjmzx/ncover.svg)](https://github.com/xjmzx/ncover/releases)
[![dependency status](https://deps.rs/repo/github/xjmzx/ncover/status.svg)](https://deps.rs/repo/github/xjmzx/ncover)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

**n.cover** is a GTK4 desktop app for picking colours and building **cover /
label artwork**. It began as a wrapper around the [`xcolor`](#the-bundled-xcolor-cli)
X11 screen picker and grew into a small artwork tool. Part of the `n.*` suite.

**Colour**

- Pick any colour on screen (the desktop's own picker on Wayland, the bundled
  `xcolor` CLI on X11) — HEX / RGB / HSL,
  copied to the clipboard.
- Recent colours collect into a compact **History palette**, with a fixed
  **Basics** strip (white, greys, black, primaries and secondaries) after it.
- **Type a colour** into the HEX / RGB / HSL field (`#fff`, `rgb(…)`,
  `hsl(…)`, `white`) and press Enter.
- **Palettes:** import `.gpl` / `.json`, export to GPL / CSS / JSON, named
  swatches, pin up to three beside the editor, plus a dedicated Palettes view.

**Artwork**

- Open **PNG / SVG / JPEG / WebP**, or **Browse** a folder and scroll it with the
  arrow keys.
- Click any pixel to pick it; build a palette from an image (quantised) or from
  an SVG (its *declared* colours, with fonts and text).
- Place a source on a square canvas (200–1000 px) with drag, zoom, snapping and a
  grid.
- **Build:** a blank canvas (white, or clear for a transparent start), Invert, a background colour behind the picture,
  centred squares, a square border drawn over the edges, and a mask — disc, rounded or chamfered square, fitted to
  the canvas or to the artwork — with alpha / white / colour / gradient
  corners. The steps stack.
- **Colour wells** for every colour a step uses (type, square, border, background,
  mask fills, Batch's fills): the system colour chooser, plus a palette
  button holding your current pick, recent colours and pinned palettes.
- **Type:** words set in any installed font, sized as a fraction of the
  canvas (2%–200%, on a logarithmic slider), with tracking, line height and a
  nine-way placement grid. The controls edit the last type step live. Saved as SVG, type is **outlines**, never a font
  reference, so the file looks the same on a machine without the font.
- A **Source / Result** rail to compare the raw image against what you built.
- Save as PNG or **SVG** (when every step has a vector form; the tooltip says
  why when not), or **Overwrite** the original PNG or JPEG in place, in its
  own format. **Template** keeps an image as a faint guide that is never
  written, to trace over.
- **Batch** the same recipe over a folder, a list of release folders (such
  as ndisc's Export list), or an ndisc-published discography, with a live
  grid of every file it would touch and a dry run. It writes to an output
  folder, or (Cap, Square, Pad, Convert) back into the library in place, keeping each
  original in an originals folder with a log and a **Put back last run**.
  A fourth scope, **Label art**, takes ndisc's `_labels` folder of
  record-label images.
  Framings: **Cover** and **Fit** write a square PNG (with an
  optional disc); **Cap** shrinks oversized images, **Square** crops
  off-square ones to their centre, and **Pad** fills them out to a square;
  these three keep each file's format and skip files they would not change.
  **Convert** turns a PNG into a JPEG of the same pixels (`cover.png` →
  `cover.jpg`), refusing one with transparency and leaving other files alone.

Save PNG… always writes PNG (the disc mask needs alpha); Overwrite keeps the
original's format.

## Install

From [Releases](https://github.com/xjmzx/ncover/releases), on Linux x86_64:

``` shell
sudo apt install ./ncover_*_amd64.deb
```

That installs **two** binaries: `ncover` (the app) and `xcolor` (the X11 picker
it shells out to for screen picks). Or build from source, below.

## Build

`n.cover` needs GTK 4. It shells out to the `xcolor` CLI, which is built
alongside it and needs [xcb](https://xcb.freedesktop.org) and
[Xlib](https://www.x.org/wiki/).

``` shell
make gui                              # build target/release/ncover
make install-gui PREFIX=$HOME/.local  # user install (~/.local/bin + .desktop)
```

`make install-all` additionally installs the `xcolor` CLI, its man page and
icons under `PREFIX` (default `/usr/local`). To build the latest from git:

``` shell
cargo install --git 'https://github.com/xjmzx/ncover.git'
```

Releases are cut by pushing a tag: `make version V=x.y.z`, update
`CHANGELOG.md`, commit, then `git tag v0.2.0 && git push --tags`.

## The bundled `xcolor` CLI

`n.cover` uses `xcolor` — the X11 screen picker this repository is forked from —
for its screen picks. It is also a capable standalone tool, and its own
documentation follows.

## Usage

Simply invoke the `xcolor` command to select a color. The selected color will be
printed to the standard output.

``` text
xcolor 0.5.0
Samuel Laurén <samuel.lauren@iki.fi>:Callum Osmotherly <acheronfail@gmail.com>
Lightweight color picker for X11

USAGE:
    xcolor [OPTIONS]

FLAGS:
    -h, --help       Prints help information
    -V, --version    Prints version information

OPTIONS:
    -c, --custom <FORMAT>                Custom output format
    -f, --format <NAME>                  Output format (defaults to hex) [possible values: hex, HEX, hex!, HEX!, plain,
                                         rgb]
    -P, --preview-size <PREVIEW_SIZE>    Size of preview, must be odd (defaults to 255)
    -S, --scale <SCALE>                  Scale of magnification (defaults to 8)
    -s, --selection <SELECTION>          Output to selection (defaults to clipboard) [possible values: primary,
                                         secondary, clipboard]
```

## Saving to Selection

By default, the selected color is printed to the standard output. By specifying
the `-s` flag, `xcolor` can be instructed to instead save the color to X11's
selection. The selection to use can be specified as an argument. Possible
selection values are `clipboard` (the default), `primary`, and `secondary`.

Because of the way selections work in X11, `xcolor` forks into background when
`-s` mode is used. This behavior can be disabled by defining `XCOLOR_FOREGROUND`
environment variable.

## Color Preview

The `-S` or `--scale` flag controls the upscaling (or zoom) of the preview. By
default it is set to `8` which indicates an 8x zoom level.

The `-P` or `--preview-size` flag controls the size of the preview in pixels. So
that the preview always has a center pixel this number must be odd, if an even
number is passed then it will be changed to the next odd number.

## Formatting

By default, the color values will be printed in lowercase hexadecimal format.
The output format can be changed using the `-f NAME` switch. Supported format
names are listed below:

| Format Specifier | Description                               | Example               | Custom Format Equivalent |
| ---------------- | ----------------------------------------- | --------------------- | ------------------------ |
| `hex`            | Lowercase hexadecimal (default)           | `#ff00ff`             | `#%{02hr}%{02hg}%{02hb}` |
| `HEX`            | Uppercase hexadecimal                     | `#00FF00`             | `#%{02Hr}%{02Hg}%{02Hb}` |
| `hex!`           | Compact lowercase hexadecimal<sup>1</sup> | `#fff`                | Not expressible          |
| `HEX!`           | Compact uppercase hexadecimal<sup>1</sup> | `#F0F`                | Not expressible          |
| `rgb`            | Decimal RGB                               | `rgb(255, 255, 255)`  | `rgb(%{r}, %{g}, %{b})`  |
| `plain`          | Decimal with semicolon separators         | `0;0;0`               | `%{r};%{g};%{b}`         |

**1**: The compact form refers to CSS three-letter color codes as specified by [CSS
Color Module Level 3](https://www.w3.org/TR/2018/PR-css-color-3-20180315/#rgb-color).
If the color is not expressible in three-letter form, the regular six-letter
form will be used.

## Custom Formats

The `-f` switch provides quick access to some commonly used formatting options.
However, if custom output formatting is desired, this can be achieved using the
`-c FORMAT` switch. The `FORMAT` parameter specifies a template for the output
and supports a simple template language.

`FORMAT` templates can contain special expansions that are written inside
`%{...}` blocks. These blocks will be expanded into color values according to
the specifiers defined inside the block. Here are some examples of valid format
strings and what they might translate to:

| Format String            | Example Output     |
| ------------------------ | ------------------ |
| `%{r}, %{g}, %{b}`       | `255, 0, 100`      |
| `Green: %{-4g}`          | `Green: ---7`      |
| `#%{02hr}%{02hg}%{02hb}` | `#00ff00`          |
| `%{016Br}`               | `0000000000000011` |

Expansion blocks in format strings always contain a channel specifier (`r` for
red, `g` for green, and `b` for blue). Additionally, they can contain an
optional number format specifier (`h` for lowercase hexadecimal, `H` for
uppercase hexadecimal, `o` for octal, `B` for binary, and `d` for decimal) and
an optional padding specifier consisting of a character to use for padding and
the length the string should be padded to. We can use these rules to decode the
above example string:

``` text
  %{016Br}
    | |||
    | ||`- Channel (red)
    | |`-- Number format specifier (binary)
    | `--- Padding length (16)
    `----- Character to use for padding (0)
```

In the output, we get the contents of the red color channel formatted in binary
and padded with zeroes to be sixteen characters long.

## Issues

Bugs & Issues should be reported at [GitHub](https://github.com/xjmzx/ncover/issues).

## Credits & license

`n.cover` and the modernised CLI are maintained by **xjmzx**. The `xcolor` CLI
was originally written by **Samuel Laurén**
([`Soft/xcolor`](https://github.com/Soft/xcolor)), with contributions from Callum
Osmotherly and others. MIT-licensed, as upstream.
