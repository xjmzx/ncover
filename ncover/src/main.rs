use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use gio::prelude::*;
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::gdk_pixbuf;
use gtk::{
    glib, Application, ApplicationWindow, Box as GBox, Button, DrawingArea, Entry, HeaderBar,
    Label, ListBox, Orientation, Separator, ToggleButton,
};
use gtk4 as gtk;
use serde::{Deserialize, Serialize};

mod batch;
mod color;
mod composition;
mod palette;
mod raster;
mod samples;
mod svg;
mod text;
mod vector;
mod writeback;

use batch::*;
use color::*;
use composition::*;
use palette::*;
use raster::*;
use samples::*;
use svg::*;
use text::*;
use vector::*;
use writeback::*;

const APP_ID: &str = "io.github.xjmzx.NCover";
const HISTORY_LIMIT: usize = 32;

/// How many of the most-recent history colours become the compact "History
/// palette" — a readable strip you scan at a glance, not the whole 32-deep list.
const HISTORY_PALETTE: usize = 10;

/// How many palettes ride along on the Picker view beside the History palette.
const PINNED_MAX: usize = 3;

/// Swatches per row before a palette wraps. Ten reads as a row you can count at
/// a glance; more and it becomes a wall.
const SWATCHES_PER_ROW: usize = 10;

#[derive(Default, Serialize, Deserialize, Debug)]
struct AppData {
    #[serde(default)]
    format: Format,
    #[serde(default)]
    history: Vec<Rgb>,
    #[serde(default)]
    palettes: Vec<Palette>,
    /// The palettes shown compactly on the Picker view, most-recent first, by
    /// NAME. Capped at [`PINNED_MAX`]. It is both "the last few you used" (using a
    /// palette's swatch moves it to the front) and "the ones you chose" (the
    /// Palettes view pins/unpins explicitly) — one list, so the two never fight.
    #[serde(default)]
    pinned: Vec<String>,
    /// Open on the Help page at launch. Defaults TRUE, so a fresh install is
    /// onboarded. (It was the getting-started panel's visibility until the
    /// panel became the Help page; the field name is kept so settings carry.)
    #[serde(default = "yes")]
    tips: bool,
    /// The output canvas size. One of CANVAS_SIZES; anything else is ignored.
    #[serde(default = "default_canvas")]
    canvas: i32,

    /// Collapsed state per section, so the window comes back the way you left it.
    #[serde(default = "yes")]
    open_history: bool,
    #[serde(default = "yes")]
    open_palettes: bool,
    /// The Picker page's side columns: the colour column on the left, the
    /// Source / Result rail on the right. Each can be hidden for room.
    #[serde(default = "yes")]
    show_colours: bool,
    #[serde(default = "yes")]
    show_rail: bool,
    /// Have the sample files been written? Set ONCE, on the first run that seeds
    /// them.
    ///
    /// This is what makes "delete a sample and it stays deleted" true. Seeding on
    /// every launch would mean the user could never actually get rid of them —
    /// a demo file that keeps coming back is not a demo, it is litter.
    #[serde(default)]
    seeded: bool,
    /// Where Batch keeps the originals it replaces in the library. Chosen
    /// once and remembered; the write-back log lives in it.
    #[serde(default)]
    originals: Option<PathBuf>,
    /// The folder the last cover list was loaded from, where List… opens.
    #[serde(default)]
    list_dir: Option<PathBuf>,
}

fn default_canvas() -> i32 {
    CANVAS_DEFAULT
}

fn yes() -> bool {
    true
}

fn data_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ncover/data.json")
}

fn load_data() -> AppData {
    let path = data_path();
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_data(data: &AppData) -> Result<()> {
    let path = data_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("creating config dir")?;
    }
    let s = serde_json::to_string_pretty(data)?;
    fs::write(&path, s).context("writing data.json")?;
    Ok(())
}

// ---------- picker subprocess ----------

fn find_xcolor() -> Option<PathBuf> {
    // 1. Adjacent to the running binary (for `cargo run` and Makefile install)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let adj = dir.join("xcolor");
            if adj.is_file() {
                return Some(adj);
            }
        }
    }
    // 2. PATH lookup
    if let Ok(path_var) = std::env::var("PATH") {
        for p in path_var.split(':') {
            let cand = Path::new(p).join("xcolor");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Whether GDK is on Wayland. There the `xcolor` CLI cannot work at all — a
/// rootless XWayland refuses GetImage on the root window (BadMatch) — so the
/// pick has to be the compositor's own, through the Screenshot portal.
#[cfg(target_os = "linux")]
fn on_wayland() -> bool {
    gtk::gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkWaylandDisplay")
}

#[cfg(target_os = "linux")]
fn pick_color_portal<F>(parent: &ApplicationWindow, on_picked: F)
where
    F: Fn(Rgb) + 'static,
{
    use ashpd::desktop::{Color, ResponseError};
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let picked = async { Color::pick().send().await?.response() }.await;
        match picked {
            Ok(c) => {
                let ch = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                on_picked(Rgb { r: ch(c.red()), g: ch(c.green()), b: ch(c.blue()) });
            }
            // Esc in the compositor's picker: not an error worth a dialog.
            Err(ashpd::Error::Response(ResponseError::Cancelled)) => {}
            Err(e) => show_error(&parent, &format!("Screen pick failed: {e}")),
        }
    });
}

fn pick_color<F>(parent: &ApplicationWindow, on_picked: F)
where
    F: Fn(Rgb) + 'static,
{
    #[cfg(target_os = "linux")]
    if on_wayland() {
        return pick_color_portal(parent, on_picked);
    }
    let Some(bin) = find_xcolor() else {
        show_error(parent, "xcolor binary not found in PATH");
        return;
    };
    let proc = match gio::Subprocess::newv(
        &[
            bin.as_os_str(),
            std::ffi::OsStr::new("-f"),
            std::ffi::OsStr::new("hex"),
        ],
        gio::SubprocessFlags::STDOUT_PIPE,
    ) {
        Ok(p) => p,
        Err(e) => {
            show_error(parent, &format!("Failed to launch xcolor: {e}"));
            return;
        }
    };
    let parent = parent.clone();
    proc.communicate_utf8_async(
        None::<String>,
        gio::Cancellable::NONE,
        move |res| match res {
            Ok((Some(stdout), _)) => match Rgb::from_hex(&stdout) {
                Some(c) => on_picked(c),
                None => show_error(
                    &parent,
                    &format!("Could not parse picker output: {}", stdout.trim()),
                ),
            },
            Ok(_) => show_error(&parent, "Picker returned no output"),
            Err(e) => show_error(&parent, &format!("Picker failed: {e}")),
        },
    );
}

fn show_error(parent: &ApplicationWindow, msg: &str) {
    let dlg = gtk::AlertDialog::builder()
        .message("n.cover")
        .detail(msg)
        .modal(true)
        .build();
    dlg.show(Some(parent));
}

// ---------- state ----------

struct State {
    data: AppData,
    current: Option<Rgb>,
    swatch: DrawingArea,
    /// The current colour's text, editable: type a colour and press Enter.
    code_label: gtk::Entry,
    fmt_hex: ToggleButton,
    fmt_rgb: ToggleButton,
    fmt_hsl: ToggleButton,
    palettes_list: ListBox,
    /// The compact strips on the Picker view: History palette + pinned palettes.
    pinned_box: GBox,
}

type SharedState = Rc<RefCell<State>>;

fn copy_to_clipboard(window: &ApplicationWindow, text: &str) {
    let display = gtk::prelude::WidgetExt::display(window);
    let clip: gtk::gdk::Clipboard = display.clipboard();
    clip.set_text(text);
}

fn refresh_swatch(state: &State) {
    state.swatch.queue_draw();
}

fn refresh_code(state: &State) {
    let txt = match state.current {
        Some(c) => c.format(state.data.format),
        None => String::new(),
    };
    state.code_label.set_text(&txt);
    state.code_label.remove_css_class("error");
}

fn refresh_format_toggles(state: &State) {
    state.fmt_hex.set_active(state.data.format == Format::Hex);
    state.fmt_rgb.set_active(state.data.format == Format::Rgb);
    state.fmt_hsl.set_active(state.data.format == Format::Hsl);
}

fn refresh_history_ui(state: &State, window: &ApplicationWindow, shared: &SharedState) {
    // History no longer has a section of its own — it lives as the compact
    // History palette in the Palettes area. "Refreshing history" is rebuilding
    // that strip. The name stays so every caller reads the same.
    refresh_pinned_ui(state, window, shared);
}

fn refresh_palettes_ui(state: &State, window: &ApplicationWindow, shared: &SharedState) {
    while let Some(child) = state.palettes_list.first_child() {
        state.palettes_list.remove(&child);
    }
    for (idx, pal) in state.data.palettes.iter().enumerate() {
        let row = build_palette_row(pal.clone(), idx, window, shared);
        state.palettes_list.append(&row);
    }
}

/// Both palette surfaces at once. Anything that changes the palettes OR the pins
/// must call this, or the Palettes view and the Picker's compact strips drift.
fn refresh_palettes_all(state: &State, window: &ApplicationWindow, shared: &SharedState) {
    refresh_palettes_ui(state, window, shared);
    refresh_pinned_ui(state, window, shared);
}

/// Is this palette currently pinned to the Picker view?
fn is_pinned(data: &AppData, name: &str) -> bool {
    data.pinned.iter().any(|n| n == name)
}

/// Move a palette to the front of the pinned list (most-recent), capped. Used
/// both by an explicit pin and by "you just used this palette".
fn pin_to_front(data: &mut AppData, name: &str) {
    data.pinned.retain(|n| n != name);
    data.pinned.insert(0, name.to_string());
    data.pinned.truncate(PINNED_MAX);
}

/// Toggle a pin. Returns the new state. Pinning caps at [`PINNED_MAX`], dropping
/// the oldest — the Picker view has room for a few, not a library.
fn toggle_pin(data: &mut AppData, name: &str) -> bool {
    if let Some(pos) = data.pinned.iter().position(|n| n == name) {
        data.pinned.remove(pos);
        false
    } else {
        pin_to_front(data, name);
        true
    }
}

/// Rebuild the Picker view's compact strips: the History palette, then the
/// pinned palettes (resolved by name, newest first). This is the small,
/// scan-at-a-glance surface; the full editable list lives in the Palettes view.
fn refresh_pinned_ui(state: &State, window: &ApplicationWindow, shared: &SharedState) {
    while let Some(child) = state.pinned_box.first_child() {
        state.pinned_box.remove(&child);
    }

    let hist: Vec<Rgb> = state
        .data
        .history
        .iter()
        .take(HISTORY_PALETTE)
        .copied()
        .collect();
    if hist.is_empty() {
        let empty = Label::new(Some("Pick a colour — your recent colours collect here as a palette."));
        empty.add_css_class("dim-label");
        empty.set_wrap(true);
        empty.set_xalign(0.0);
        state.pinned_box.append(&empty);
    } else {
        // The History strip is the compact strip plus a Clear — the only edit it
        // gets, and the home for the clear that used to live in the old History
        // section's header.
        let strip = GBox::new(Orientation::Vertical, 3);
        strip.set_margin_top(4);
        strip.set_margin_bottom(4);
        let head = GBox::new(Orientation::Horizontal, 6);
        let lbl = Label::new(Some(&format!("History  ·  {}", hist.len())));
        lbl.add_css_class("dim-label");
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        head.append(&lbl);
        let clear = Button::from_icon_name("edit-clear-symbolic");
        clear.add_css_class("flat");
        clear.set_tooltip_text(Some("Clear the colour history"));
        clear.connect_clicked(clone!(
            #[strong]
            shared,
            #[weak]
            window,
            move |_| {
                {
                    let mut s = shared.borrow_mut();
                    s.data.history.clear();
                    let _ = save_data(&s.data);
                }
                let s = shared.borrow();
                refresh_history_ui(&s, &window, &shared);
            }
        ));
        head.append(&clear);
        strip.append(&head);
        strip.append(&build_swatch_flow(&hist, state.data.format, window, shared));
        state.pinned_box.append(&strip);
    }

    // Basics: white, black, greys, the primaries and secondaries. Built in
    // and fixed, so white is always one click away.
    let basics: Vec<Rgb> = BASICS.iter().filter_map(|h| Rgb::from_hex(h)).collect();
    state
        .pinned_box
        .append(&build_compact_strip("Basics", &basics, state.data.format, window, shared));

    let mut shown = 0;
    for name in &state.data.pinned {
        if shown >= PINNED_MAX {
            break;
        }
        if let Some(p) = state.data.palettes.iter().find(|p| &p.name == name) {
            let cols: Vec<Rgb> = p.colors.iter().map(|s| s.rgb).collect();
            let title = if p.name.is_empty() {
                "(unnamed)".to_string()
            } else {
                p.name.clone()
            };
            state.pinned_box.append(&build_compact_strip(
                &title,
                &cols,
                state.data.format,
                window,
                shared,
            ));
            shown += 1;
        }
    }

    if shown == 0 && !hist.is_empty() {
        let hint = Label::new(Some("Pin palettes in the Palettes view to keep them here."));
        hint.add_css_class("dim-label");
        hint.set_wrap(true);
        hint.set_xalign(0.0);
        state.pinned_box.append(&hint);
    }
}

/// A wrapping row of small square swatches. Clicking a square selects and copies
/// that colour — the same act as clicking a swatch anywhere else.
fn build_swatch_flow(
    colors: &[Rgb],
    fmt: Format,
    window: &ApplicationWindow,
    shared: &SharedState,
) -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    // Ten to a row, then wrap; squares touch. NOT homogeneous — homogeneous
    // stretches each cell to fill the width, which turns the squares into
    // gap-separated rectangles. Non-homogeneous cells hug the 22px chip, so with
    // zero spacing and zero child padding the squares sit edge to edge.
    flow.set_max_children_per_line(SWATCHES_PER_ROW as u32);
    flow.set_column_spacing(0);
    flow.set_row_spacing(0);
    flow.set_homogeneous(false);
    // Fill, NOT Start: a Start-aligned FlowBox shrink-wraps to its minimum width
    // (one column), which stacks every swatch vertically. Fill gives it the
    // column's width so it lays out left-to-right and wraps at ten. Non-
    // homogeneous keeps the squares square; the leftover width sits to the right.
    flow.set_halign(gtk::Align::Fill);
    flow.add_css_class("swatch-flow");
    for color in colors {
        let c = *color;
        let chip = DrawingArea::new();
        chip.set_size_request(22, 22);
        chip.set_draw_func(move |_, cr, w, h| {
            cr.set_source_rgb(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            let _ = cr.fill();
        });
        chip.set_tooltip_text(Some(&format!("{} — click to select + copy", c.format(fmt))));
        let click = gtk::GestureClick::new();
        click.connect_pressed(clone!(
            #[strong]
            shared,
            #[weak]
            window,
            move |_, _, _, _| {
                let mut s = shared.borrow_mut();
                s.current = Some(c);
                refresh_swatch(&s);
                refresh_code(&s);
                copy_to_clipboard(&window, &c.format(s.data.format));
            }
        ));
        chip.add_controller(click);
        flow.insert(&chip, -1);
    }
    flow
}

/// A colour well that knows this app's own colours — the macOS sibling's
/// PaletteWell. Two buttons, linked: the swatch opens the system colour
/// chooser (GTK's ColorDialog, the Mac's Colours panel) for any colour at
/// all, and the palette button beside it holds the current pick, the recent
/// colours and the pinned palettes. Having just picked a colour off the
/// artwork, it is one click from the control that needs it.
///
/// Choosing here is NOT picking: it sets the well and touches neither the
/// current colour nor the history, or setting a fill to a colour you already
/// had would reorder the very list you took it from under your hand.
#[derive(Clone)]
struct ColourWell {
    /// The two buttons; this is what goes in a layout.
    widget: GBox,
    colour: Rc<Cell<Rgb>>,
    swatch: gtk::ColorDialogButton,
    /// Called after the person chooses a colour, from either half.
    on_take: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

fn rgba_of(c: Rgb) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, 1.0)
}

fn rgb_of(c: &gtk::gdk::RGBA) -> Rgb {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb { r: q(c.red()), g: q(c.green()), b: q(c.blue()) }
}

impl ColourWell {
    fn new(shared: &SharedState, initial: Rgb, tip: &str) -> ColourWell {
        let colour = Rc::new(Cell::new(initial));
        let dialog = gtk::ColorDialog::new();
        dialog.set_with_alpha(false);
        let swatch = gtk::ColorDialogButton::new(Some(dialog));
        swatch.set_rgba(&rgba_of(initial));
        swatch.set_tooltip_text(Some(tip));
        let pal = gtk::MenuButton::new();
        // Four small swatches, drawn in the theme's text colour: the Mac's
        // `swatchpalette`. No stock icon says this — `color-select` is an
        // eyedropper (it reads as "pick from the screen"), and Yaru draws its
        // colour and graphics icons as RGB circles or a picture frame.
        let glyph = DrawingArea::new();
        glyph.set_content_width(16);
        glyph.set_content_height(16);
        glyph.set_draw_func(|da, cr, w, h| {
            let fg = da.color();
            let s = (w.min(h) as f64 - 2.0) / 2.0;
            let (ox, oy) = ((w as f64 - 2.0 * s - 2.0) / 2.0, (h as f64 - 2.0 * s - 2.0) / 2.0);
            for (i, a) in [1.0, 0.75, 0.5, 0.3].into_iter().enumerate() {
                let (x, y) = ((i % 2) as f64, (i / 2) as f64);
                cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, fg.alpha() as f64 * a);
                cr.rectangle(ox + x * (s + 2.0), oy + y * (s + 2.0), s, s);
                let _ = cr.fill();
            }
        });
        pal.set_child(Some(&glyph));
        pal.set_tooltip_text(Some("Your current pick, recent colours and pinned palettes"));
        let widget = GBox::new(Orientation::Horizontal, 0);
        widget.add_css_class("linked");
        widget.set_valign(gtk::Align::Center);
        widget.append(&swatch);
        widget.append(&pal);
        let well = ColourWell { widget, colour, swatch, on_take: Rc::new(RefCell::new(None)) };

        // The chooser's answer. `set` stores the colour BEFORE moving the
        // button, so a colour set from code arrives here equal and is not
        // mistaken for a choice.
        let w = well.clone();
        well.swatch.connect_rgba_notify(move |b| {
            let c = rgb_of(&b.rgba());
            if c != w.colour.get() {
                w.colour.set(c);
                w.took();
            }
        });

        let pop = gtk::Popover::new();
        pal.set_popover(Some(&pop));
        // Rebuilt every time it opens, so it is never a stale copy of the
        // history or the pins.
        let w = well.clone();
        let shared = shared.clone();
        pal.set_create_popup_func(move |b| {
            let Some(pop) = b.popover().and_downcast::<gtk::Popover>() else { return };
            pop.set_child(Some(&w.choices(&shared, &pop)));
        });
        well
    }

    fn get(&self) -> Rgb {
        self.colour.get()
    }

    /// Set from code (undo, a document): no `on_take`.
    fn set(&self, c: Rgb) {
        if self.colour.get() != c {
            self.colour.set(c);
            self.swatch.set_rgba(&rgba_of(c));
        }
    }

    fn took(&self) {
        let hook = self.on_take.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    fn choices(&self, shared: &SharedState, pop: &gtk::Popover) -> GBox {
        let s = shared.borrow();
        let fmt = s.data.format;
        let mut groups: Vec<(String, Vec<Rgb>)> = Vec::new();
        if let Some(c) = s.current {
            groups.push(("Current".into(), vec![c]));
        }
        if !s.data.history.is_empty() {
            groups.push(("Recent".into(), s.data.history.iter().take(SWATCHES_PER_ROW * 2).copied().collect()));
        }
        for name in s.data.pinned.iter().take(PINNED_MAX) {
            if let Some(p) = s.data.palettes.iter().find(|p| &p.name == name) {
                let title = if p.name.is_empty() { "(unnamed)".to_string() } else { p.name.clone() };
                groups.push((title, p.colors.iter().map(|w| w.rgb).collect()));
            }
        }
        drop(s);
        let col = GBox::new(Orientation::Vertical, 8);
        col.set_margin_top(6);
        col.set_margin_bottom(6);
        col.set_margin_start(6);
        col.set_margin_end(6);
        if groups.is_empty() {
            let l = Label::new(Some("Nothing yet \u{2014} pick a colour, or pin a palette in Palettes."));
            l.add_css_class("dim-label");
            l.set_wrap(true);
            l.set_max_width_chars(28);
            col.append(&l);
            return col;
        }
        for (title, colours) in groups {
            let head = Label::new(Some(&title));
            head.add_css_class("dim-label");
            head.set_xalign(0.0);
            col.append(&head);
            let flow = gtk::FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_max_children_per_line(SWATCHES_PER_ROW as u32);
            flow.set_min_children_per_line(SWATCHES_PER_ROW.min(colours.len()) as u32);
            flow.set_column_spacing(0);
            flow.set_row_spacing(0);
            flow.add_css_class("swatch-flow");
            for c in colours {
                let chip = DrawingArea::new();
                chip.set_size_request(22, 22);
                chip.set_draw_func(move |_, cr, w, h| {
                    cr.set_source_rgb(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0);
                    cr.rectangle(0.0, 0.0, w as f64, h as f64);
                    let _ = cr.fill();
                });
                chip.set_tooltip_text(Some(&c.format(fmt)));
                let click = gtk::GestureClick::new();
                let (me, pop) = (self.clone(), pop.clone());
                click.connect_released(move |_, _, _, _| {
                    me.set(c);
                    pop.popdown();
                    me.took();
                });
                chip.add_controller(click);
                flow.insert(&chip, -1);
            }
            col.append(&flow);
        }
        col
    }
}

/// A compact palette: a title over the swatch flow. Read-mostly — no edit
/// affordances, that is the Palettes view's job.
fn build_compact_strip(
    title: &str,
    colors: &[Rgb],
    fmt: Format,
    window: &ApplicationWindow,
    shared: &SharedState,
) -> GBox {
    let strip = GBox::new(Orientation::Vertical, 3);
    strip.set_margin_top(4);
    strip.set_margin_bottom(4);

    let head = Label::new(Some(&format!("{title}  ·  {}", colors.len())));
    head.add_css_class("dim-label");
    head.set_xalign(0.0);
    strip.append(&head);
    strip.append(&build_swatch_flow(colors, fmt, window, shared));
    strip
}

fn build_palette_row(
    pal: Palette,
    idx: usize,
    window: &ApplicationWindow,
    shared: &SharedState,
) -> GBox {
    let row = GBox::new(Orientation::Vertical, 4);
    row.set_margin_top(4);
    row.set_margin_bottom(4);
    row.set_margin_start(6);
    row.set_margin_end(6);

    let header = GBox::new(Orientation::Horizontal, 8);
    let title = Label::new(Some(&format!(
        "{} ({})",
        if pal.name.is_empty() {
            "(unnamed)"
        } else {
            &pal.name
        },
        pal.colors.len()
    )));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.add_css_class("heading");
    header.append(&title);

    // Pin toggle — decides whether this palette rides along on the Picker view.
    // Reflects the current state so it is a status as much as a control.
    let pin_name = pal.name.clone();
    let pin_btn = ToggleButton::new();
    pin_btn.set_icon_name("view-pin-symbolic");
    pin_btn.set_active(is_pinned(&shared.borrow().data, &pin_name));
    pin_btn.set_tooltip_text(Some(&format!(
        "Pin to the Edit page's colours column (keeps up to {PINNED_MAX} beside History)"
    )));
    pin_btn.connect_toggled(clone!(
        #[strong]
        shared,
        #[weak]
        window,
        move |_| {
            {
                let mut s = shared.borrow_mut();
                toggle_pin(&mut s.data, &pin_name);
                let _ = save_data(&s.data);
            }
            // Rebuilds the rows (so every pin toggle reflects the new cap) and
            // the compact strips together.
            let s = shared.borrow();
            refresh_palettes_all(&s, &window, &shared);
        }
    ));
    header.append(&pin_btn);

    let add_current = Button::from_icon_name("list-add-symbolic");
    add_current.set_tooltip_text(Some("Add current color"));
    add_current.connect_clicked(clone!(
        #[strong]
        shared,
        #[weak]
        window,
        move |_| {
            {
                let mut s = shared.borrow_mut();
                let Some(c) = s.current else {
                    return;
                };
                if let Some(p) = s.data.palettes.get_mut(idx) {
                    if !p.colors.iter().any(|s| s.rgb == c) {
                        p.colors.push(Swatch::new(c));
                    }
                }
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_palettes_all(&s, &window, &shared);
        }
    ));
    header.append(&add_current);

    let export_btn = Button::from_icon_name("document-save-symbolic");
    export_btn.set_tooltip_text(Some("Export palette"));
    export_btn.connect_clicked(clone!(
        #[strong]
        shared,
        #[weak]
        window,
        move |_| {
            export_palette(&window, &shared, idx);
        }
    ));
    header.append(&export_btn);

    let del_btn = Button::from_icon_name("user-trash-symbolic");
    del_btn.set_tooltip_text(Some("Delete palette"));
    del_btn.connect_clicked(clone!(
        #[strong]
        shared,
        #[weak]
        window,
        move |_| {
            {
                let mut s = shared.borrow_mut();
                if idx < s.data.palettes.len() {
                    let removed = s.data.palettes.remove(idx);
                    // A deleted palette can no longer be pinned — drop it, or the
                    // Picker view would try to resolve a name that is gone.
                    s.data.pinned.retain(|n| n != &removed.name);
                }
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_palettes_all(&s, &window, &shared);
        }
    ));
    header.append(&del_btn);

    row.append(&header);

    let pal_name = pal.name.clone();
    // Same layout as the compact strips: ten per row, no gap, wrap. A palette
    // should read the same on both surfaces.
    let chips = gtk::FlowBox::new();
    chips.set_selection_mode(gtk::SelectionMode::None);
    chips.set_max_children_per_line(SWATCHES_PER_ROW as u32);
    chips.set_column_spacing(0);
    chips.set_row_spacing(0);
    chips.set_homogeneous(false);
    // Fill so it wraps at ten across the width; Start would collapse it to a
    // single vertical column. See build_swatch_flow.
    chips.set_halign(gtk::Align::Fill);
    chips.add_css_class("swatch-flow");
    for (cidx, swatch) in pal.colors.iter().enumerate() {
        let color = &swatch.rgb;
        let chip = DrawingArea::new();
        chip.set_size_request(22, 22);
        let c = *color;
        chip.set_draw_func(move |_, cr, w, h| {
            cr.set_source_rgb(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            let _ = cr.fill();
        });
        let click = gtk::GestureClick::new();
        click.set_button(0); // any button
        let pal_name = pal_name.clone();
        click.connect_pressed(clone!(
            #[strong]
            shared,
            #[weak]
            window,
            move |g, _, _, _| {
                let btn = g.current_button();
                if btn == 3 {
                    // right-click removes
                    {
                        let mut s = shared.borrow_mut();
                        if let Some(p) = s.data.palettes.get_mut(idx) {
                            if cidx < p.colors.len() {
                                p.colors.remove(cidx);
                            }
                        }
                        let _ = save_data(&s.data);
                    }
                    let s = shared.borrow();
                    refresh_palettes_all(&s, &window, &shared);
                } else {
                    // Using an UNPINNED palette brings it onto the Picker view —
                    // "the last few you used". Already-pinned ones do not reorder,
                    // to keep the strip from shuffling under every click.
                    let newly_pinned = {
                        let mut s = shared.borrow_mut();
                        s.current = Some(c);
                        refresh_swatch(&s);
                        refresh_code(&s);
                        copy_to_clipboard(&window, &c.format(s.data.format));
                        if !pal_name.is_empty() && !is_pinned(&s.data, &pal_name) {
                            pin_to_front(&mut s.data, &pal_name);
                            let _ = save_data(&s.data);
                            true
                        } else {
                            false
                        }
                    };
                    if newly_pinned {
                        let s = shared.borrow();
                        refresh_palettes_all(&s, &window, &shared);
                    }
                }
            }
        ));
        chip.add_controller(click);
        chip.set_tooltip_text(Some(&match &swatch.name {
            Some(n) => format!("{n} — {} (left: select+copy, right: remove)", c.hex()),
            None => format!("{} (left: select+copy, right: remove)", c.hex()),
        }));
        chips.insert(&chip, -1);
    }
    row.append(&chips);
    row.append(&Separator::new(Orientation::Horizontal));
    row
}

/// Read a palette off disk and add it. The app could always *export* and never
/// *import*, so a palette that left the app could never come back — the reason
/// the suite's theme palettes had to be hand-written into data.json.
fn import_palette(window: &ApplicationWindow, shared: &SharedState) {
    let dlg = gtk::FileDialog::builder()
        .title("Import palette (.gpl / .json)")
        .build();
    dlg.open(
        Some(window),
        gio::Cancellable::NONE,
        clone!(
            #[weak]
            window,
            #[strong]
            shared,
            move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                match read_palette(&path) {
                    Ok(mut pal) => {
                        {
                            let mut s = shared.borrow_mut();
                            // Don't silently merge into a same-named palette —
                            // suffix instead, so an import never mutates
                            // something the user already had.
                            let taken: Vec<String> =
                                s.data.palettes.iter().map(|p| p.name.clone()).collect();
                            if taken.contains(&pal.name) {
                                let base = pal.name.clone();
                                let mut n = 2;
                                while taken.contains(&format!("{base} ({n})")) {
                                    n += 1;
                                }
                                pal.name = format!("{base} ({n})");
                            }
                            s.data.palettes.push(pal);
                            let _ = save_data(&s.data);
                        }
                        let s = shared.borrow();
                        refresh_palettes_all(&s, &window, &shared);
                    }
                    Err(e) => show_error(&window, &format!("Import failed: {e}")),
                }
            }
        ),
    );
}

/// The image section: open, view, pick a pixel, extract a palette.
/// The Help page: what the app does, grouped by page, as cards in a centred
/// column (two side by side when the window is wide). Each card is a heading
/// and one-line bullets, no prose. `to_edit` is the header's Edit toggle, so
/// "Start editing" flips the same switch as the header.
fn build_help(window: &ApplicationWindow, shared: &SharedState, to_edit: &ToggleButton) -> gtk::ScrolledWindow {
    let col = GBox::new(Orientation::Vertical, 16);
    col.set_halign(gtk::Align::Center);
    col.set_valign(gtk::Align::Start);
    col.set_margin_top(24);
    col.set_margin_bottom(24);
    col.set_margin_start(16);
    col.set_margin_end(16);

    let title = Label::new(Some("Quick start"));
    title.add_css_class("title-2");
    col.append(&title);
    let sub = Label::new(Some(
        "Colours, palettes and cover art: frame and build one image in Edit, or run one recipe over many in Batch.",
    ));
    sub.add_css_class("dim-label");
    sub.set_wrap(true);
    sub.set_max_width_chars(70);
    sub.set_justify(gtk::Justification::Center);
    col.append(&sub);

    let cards = gtk::FlowBox::new();
    cards.set_selection_mode(gtk::SelectionMode::None);
    cards.set_homogeneous(false);
    cards.set_valign(gtk::Align::Start);
    cards.set_min_children_per_line(1);
    cards.set_max_children_per_line(2);
    cards.set_column_spacing(16);
    cards.set_row_spacing(16);
    cards.set_halign(gtk::Align::Center);
    let card = |head: &str, lines: &[&str]| -> GBox {
        let b = GBox::new(Orientation::Vertical, 6);
        b.add_css_class("help-card");
        b.set_size_request(400, -1);
        b.set_valign(gtk::Align::Fill);
        let h = Label::new(Some(head));
        h.add_css_class("heading");
        h.set_xalign(0.0);
        h.set_margin_bottom(2);
        b.append(&h);
        for line in lines {
            let l = Label::new(Some(&format!("\u{2022}  {line}")));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_max_width_chars(52);
            b.append(&l);
        }
        b
    };
    let edit = card("Edit", &[
        "Open a file, or Browse a folder and step with \u{2190} \u{2192}.",
        "Frame it: Fit, Cover, Centre, 1:1, or drag and scroll.",
        "Click any pixel to pick its colour.",
        "Build: Blank (White or Clear), Invert, + Background, + Square, + Border (over the edges), + Type, and a Disc. Steps stack; Reset clears them.",
        "Undo Ctrl+Z, redo Ctrl+Shift+Z or Ctrl+Y.",
        "Save PNG\u{2026} writes a copy. Overwrite replaces the original PNG or JPEG, after asking.",
    ]);
    let batch = card("Batch", &[
        "One recipe over a folder, ndisc's published releases, or a list such as ndisc's Export list.",
        "Framing: Cover, Fit, Cap (shrink only), Square (crop to the centre) or Pad (fill out to a square, nothing cropped).",
        "The grid shows every file the run would touch; Before shows them as they are.",
        "Double-click a file to open it in Edit.",
        "Batch never writes over its source: choose an Output folder, and Dry run first.",
    ]);
    let colours = card("Colours & palettes", &[
        "Pick Color picks anywhere on screen, as HEX, RGB or HSL, copied to the clipboard.",
        "Recent colours collect into the History palette.",
        "Import .gpl or .json; export GPL, CSS or JSON.",
        "Pin up to three palettes beside the editor.",
    ]);
    let formats = card("Formats & limits", &[
        "Opens PNG, SVG, JPEG and WebP.",
        "Saves PNG. Overwrite keeps the file's format (JPEG at quality 92).",
        "Canvas: square, 200\u{2013}1000 px.",
        "SVG: reads its declared colours, fonts and text.",
    ]);
    for c in [&edit, &batch, &colours, &formats] {
        cards.append(c);
    }
    col.append(&cards);

    // Samples: files that show the features off, written on first run.
    let row = GBox::new(Orientation::Horizontal, 8);
    row.set_halign(gtk::Align::Center);
    let open_dir = Button::with_label("Open samples folder");
    let restore = Button::with_label("Restore samples");
    restore.set_tooltip_text(Some(
        "Rewrite any sample you have deleted. Existing files are left alone.",
    ));
    let start = Button::with_label("Start editing");
    start.add_css_class("suggested-action");
    row.append(&open_dir);
    row.append(&restore);
    row.append(&start);
    col.append(&row);

    // The one setting this page owns: open on it at launch, or on Edit.
    let at_launch = gtk::CheckButton::with_label("Show this page when n.cover starts");
    at_launch.set_halign(gtk::Align::Center);
    at_launch.set_active(shared.borrow().data.tips);
    at_launch.connect_toggled(clone!(
        #[strong]
        shared,
        move |c| {
            let mut s = shared.borrow_mut();
            if s.data.tips != c.is_active() {
                s.data.tips = c.is_active();
                let _ = save_data(&s.data);
            }
        }
    ));
    col.append(&at_launch);

    open_dir.connect_clicked(clone!(
        #[weak]
        window,
        move |_| {
            let dir = samples_dir();
            if let Err(e) = fs::create_dir_all(&dir) {
                show_error(&window, &format!("Could not create {}: {e}", dir.display()));
                return;
            }
            let f = gio::File::for_path(&dir);
            let launcher = gtk::FileLauncher::new(Some(&f));
            launcher.launch(Some(&window), gio::Cancellable::NONE, |_| {});
        }
    ));
    restore.connect_clicked(clone!(
        #[weak]
        window,
        move |_| match write_samples() {
            Ok(0) => show_error(&window, "All samples are already there."),
            Ok(n) => show_error(&window, &format!("Restored {n} sample file(s).")),
            Err(e) => show_error(&window, &format!("Could not write samples: {e}")),
        }
    ));
    start.connect_clicked(clone!(
        #[weak]
        to_edit,
        move |_| to_edit.set_active(true)
    ));

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&col));
    scroll
}

/// The batch section: a recipe, a folder, and a run you can watch and stop.
/// A section heading in Batch's column, as the macOS sibling's titled form
/// sections: the same four titles, so the two read alike.
fn batch_heading(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.add_css_class("heading");
    l.set_xalign(0.0);
    l.set_margin_top(6);
    l
}

fn build_batch(
    window: &ApplicationWindow,
    shared: &SharedState,
    canvas: Rc<Cell<i32>>,
    size_dd: &gtk::DropDown,
    open_in_picker: OpenInPicker,
    written: Rc<Cell<u64>>,
) -> GBox {
    let src: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let dst: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    // Output into the library (Cap, Square, Pad only), the originals kept in
    // `kept`. Remembered between runs and launches.
    let into_lib = Rc::new(Cell::new(false));
    let kept: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(shared.borrow().data.originals.clone()));
    // Set when a run into the library finishes, so the recount it triggers
    // does not swap that run's results for the grid.
    let hold_results = Rc::new(Cell::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    // ndisc's manifest, loaded when you switch to that scope and reused at run,
    // so the count you saw and the set you process are the same read.
    let manifest: Rc<RefCell<Option<Manifest>>> = Rc::new(RefCell::new(None));
    // A cover list (ndisc's Export list), with the file it came from.
    let list: Rc<RefCell<Option<(PathBuf, CoverList)>>> = Rc::new(RefCell::new(None));

    // Batch is a page of its own: the controls in a column on the left
    // (`body`), above the numbered Files list, and on the right at the
    // window's full height either the grid of those files or the last run's
    // results.
    let body = GBox::new(Orientation::Vertical, 8);
    let main_stack = gtk::Stack::new();
    main_stack.set_hexpand(true);
    main_stack.set_vexpand(true);

    // --- scope: a folder, a cover list, or ndisc's published discography ---
    // The published option is only offered when ndisc has actually exported a
    // manifest. A scope that can only ever match nothing is worse than no scope.
    // Indices: 0 folder, 1 list, 2 published, 3 labels. Labels is the
    // library's `_labels` folder, so it needs the manifest's library root.
    let has_manifest = published_manifest_path().is_some();
    let scope_names: &[&str] = if has_manifest {
        &["Folder", "From a list\u{2026}", "Published discography", "Label art"]
    } else {
        &["Folder", "From a list\u{2026}"]
    };
    let row_scope = GBox::new(Orientation::Horizontal, 6);
    let scope_lbl = Label::new(Some("Scope"));
    scope_lbl.add_css_class("dim-label");
    row_scope.append(&scope_lbl);
    // The scope's STATE is this DropDown, never shown: everything downstream
    // reads `dd_scope.selected()` and listens to its notify. What you see is
    // a row of three equal icon toggles (folder · list · disc) that set it,
    // and follow it if anything else does.
    let dd_scope = gtk::DropDown::from_strings(scope_names);
    let scope_row = GBox::new(Orientation::Horizontal, 0);
    scope_row.add_css_class("linked");
    scope_row.add_css_class("mono-toggles");
    scope_row.set_homogeneous(true);
    let scope_tips = [
        ("folder-symbolic", "Folder: any tree of artwork, searched recursively."),
        ("view-list-bullet-symbolic", "From a list: a text file with one release folder per line, such as ndisc's Export list from Local covers vs Blossom. Where a line names its cover file, only that file is taken. Where it names actions, Cap and Square take only the lines marked ncover:cap or ncover:square, and the rest are counted."),
        ("media-optical-cd-audio-symbolic", "Published discography: the exact releases ndisc has published to Nostr, read from the suite's published.json. Its covers, mirrored to your output folder."),
        ("tag-symbolic", "Label art: ndisc's _labels folder under the library root (from published.json), one image per record label. The name filter does not apply here."),
    ];
    let mut scope_btns: Vec<ToggleButton> = Vec::new();
    for (i, (icon, tip)) in scope_tips.iter().enumerate().take(scope_names.len()) {
        let b = ToggleButton::new();
        // A themed icon with a fallback: tag-symbolic is Yaru's, not
        // Adwaita's, so another theme still shows a bookmark.
        let names: &[&str] = if *icon == "tag-symbolic" {
            &["tag-symbolic", "user-bookmarks-symbolic"]
        } else {
            std::slice::from_ref(icon)
        };
        b.set_child(Some(&gtk::Image::from_gicon(&gio::ThemedIcon::from_names(names))));
        b.set_tooltip_text(Some(tip));
        b.set_size_request(48, -1);
        if let Some(first) = scope_btns.first() {
            b.set_group(Some(first));
        }
        b.connect_toggled(clone!(
            #[weak]
            dd_scope,
            move |b| {
                if b.is_active() && dd_scope.selected() != i as u32 {
                    dd_scope.set_selected(i as u32);
                }
            }
        ));
        scope_row.append(&b);
        scope_btns.push(b);
    }
    scope_btns[0].set_active(true);
    dd_scope.connect_selected_notify(move |dd| {
        if let Some(b) = scope_btns.get(dd.selected() as usize) {
            if !b.is_active() {
                b.set_active(true);
            }
        }
    });
    row_scope.append(&scope_row);
    row_scope.set_hexpand(true);
    body.append(&batch_heading("What to run it over"));
    body.append(&row_scope);

    // --- folders ---
    let row_src = GBox::new(Orientation::Horizontal, 6);
    let b_src = Button::with_label("Source…");
    b_src.set_tooltip_text(Some("A folder of artwork. Searched recursively."));
    let l_src = Label::new(Some("no source folder"));
    l_src.add_css_class("dim-label");
    l_src.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    l_src.set_xalign(0.0);
    l_src.set_hexpand(true);
    row_src.append(&b_src);
    row_src.append(&l_src);
    body.append(&row_src);

    // Where the results go: a folder beside the source, or back into the
    // library itself with the originals kept. Two equal toggles, as the scope.
    let row_out = GBox::new(Orientation::Horizontal, 6);
    let out_lbl = Label::new(Some("Output"));
    out_lbl.add_css_class("dim-label");
    row_out.append(&out_lbl);
    let out_row = GBox::new(Orientation::Horizontal, 0);
    out_row.add_css_class("linked");
    out_row.add_css_class("mono-toggles");
    out_row.set_homogeneous(true);
    out_row.set_hexpand(true);
    let t_folder = ToggleButton::with_label("To a folder");
    t_folder.set_tooltip_text(Some("Write the results into an output folder, mirroring the source. The library is not touched."));
    let t_lib = ToggleButton::with_label("Into the library");
    t_lib.set_tooltip_text(Some(
        "Cap, Square, Pad and Convert only. Each cover is replaced where it is, in its own name and format (Convert: cover.png becomes cover.jpg, so rescan in ndisc after), and its original is copied first to the same place under an originals folder. Every swap is logged there, and Put back last run restores them. Cover and Fit write a PNG under another name, so they cannot.",
    ));
    t_lib.set_group(Some(&t_folder));
    t_folder.set_active(true);
    out_row.append(&t_folder);
    out_row.append(&t_lib);
    row_out.append(&out_row);
    body.append(&batch_heading("Where the results go"));
    body.append(&row_out);

    let row_dst = GBox::new(Orientation::Horizontal, 6);
    let b_dst = Button::with_label("Output…");
    b_dst.set_tooltip_text(Some(
        "Where the results go. Never the source folder — your originals are not touched.",
    ));
    let l_dst = Label::new(Some("no output folder"));
    l_dst.add_css_class("dim-label");
    l_dst.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    l_dst.set_xalign(0.0);
    l_dst.set_hexpand(true);
    row_dst.append(&b_dst);
    row_dst.append(&l_dst);
    body.append(&row_dst);

    // --- recipe ---
    body.append(&batch_heading("The recipe"));
    let row_r = GBox::new(Orientation::Horizontal, 6);

    let e_match = gtk::Entry::new();
    e_match.set_text("cover");
    e_match.set_width_chars(10);
    e_match.set_placeholder_text(Some("name filter"));
    e_match.set_tooltip_text(Some(
        "Only files whose name contains this. \u{201c}cover\u{201d} catches cover.png / cover.jpg across a music library. Empty = every image in the tree.",
    ));
    row_r.append(&e_match);

    let dd_frame = gtk::DropDown::from_strings(&["Cover", "Fit", "Cap", "Square", "Pad", "Convert"]);
    dd_frame.set_tooltip_text(Some(
        "Cover fills the square (edges cropped); Fit puts the whole image inside it. Both write a square PNG at the size.\n\nCap shrinks only images larger than the size, keeping their shape and format (JPEG stays JPEG), and leaves the rest alone. Use it to tidy a library's covers.\n\nSquare crops only images that are not square, to a square of their shorter side taken from the centre, then shrinks any larger than the size. It keeps the format and leaves square images alone. Meant for a chosen few, from a list.\n\nPad squares without cropping: the image sits in the middle of a square of its longer side, and the bars are filled (the edge colour, white, black or your picked colour). Then as Square: shrunk if larger than the size, format kept, square images left alone, the same list lines.\n\nConvert turns a PNG into a JPEG (quality 92) of the same pixels, cover.png into cover.jpg, and leaves every other file alone. A PNG with transparent areas is refused: JPEG has no room for them. From a list it takes ndisc's ncover:convert lines.\n\nA dragged placement is about ONE image's dimensions, so it is not offered here.",
    ));
    row_r.append(&dd_frame);

    let dd_disc = gtk::DropDown::from_strings(&["No disc", "Alpha", "White", "Colour", "Gradient"]);
    dd_disc.set_tooltip_text(Some(
        "Disc mask + corner fill. Colour and Gradient take their colours from the wells below, as the editor's mask fills do.",
    ));
    row_r.append(&dd_disc);
    // Pad's bar fill takes the disc's place: a disc has no room under Pad
    // (it keeps the file's format), and the row stays one row.
    let dd_pad = gtk::DropDown::from_strings(&["Edge colour", "White", "Black", "Colour"]);
    dd_pad.set_tooltip_text(Some(
        "What fills Pad's bars. Edge colour: each bar takes the average of the image edge beside it, transparency included. Colour: the Colour well below.",
    ));
    dd_pad.set_visible(false);
    row_r.append(&dd_pad);
    dd_frame.connect_selected_notify(clone!(
        #[weak]
        dd_disc,
        #[weak]
        dd_pad,
        move |dd| {
            let pad = dd.selected() == 4;
            dd_pad.set_visible(pad);
            // Neither Pad nor Convert has room for a disc.
            dd_disc.set_visible(!pad && dd.selected() != 5);
        }
    ));

    // The size, here as well as above the canvas. Batch used to read only the
    // editor's picker, which is hidden until an image is open, so with nothing
    // open a cap could not be changed from 400 at all. This is the SAME
    // setting, not a second copy: the two pickers are bound both ways, so
    // they cannot disagree. (With an image open, changing it here resizes
    // that image too, exactly as the editor's picker would.)
    let batch_sizes: Vec<String> = CANVAS_SIZES.iter().map(|n| format!("{n} px")).collect();
    let dd_size = gtk::DropDown::from_strings(&batch_sizes.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    dd_size.set_tooltip_text(Some(
        "Cover / Fit: the side of the square written. Cap: the longest side allowed; anything larger is shrunk to it.\n\nThe same setting as the canvas size above the image.",
    ));
    size_dd
        .bind_property("selected", &dd_size, "selected")
        .bidirectional()
        .sync_create()
        .build();
    row_r.append(&dd_size);
    // Convert keeps the pixels as they are, so it has no size to choose.
    dd_frame.connect_selected_notify(clone!(
        #[weak]
        dd_size,
        move |dd| dd_size.set_visible(dd.selected() != 5)
    ));

    body.append(&row_r);

    // The colours a Colour or Gradient disc, or Pad's Colour bars, use: wells,
    // as in the editor and the macOS sibling, rather than whatever was picked
    // last on another page. Only the ones the recipe uses are shown (the
    // ticker keeps that current). The recipe reads them, so they are part of
    // its key and a change re-renders the grid.
    let row_note = GBox::new(Orientation::Horizontal, 8);
    let bw_fill = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Colour: outside the disc, or Pad's bars, in every output");
    let bw_rim = ColourWell::new(shared, Rgb { r: 0, g: 0, b: 0 }, "Gradient: the colour at the disc's rim");
    let bw_corner = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Gradient: the colour at the corners");
    let mut batch_wells: Vec<(Label, ColourWell)> = Vec::new();
    for (text, w) in [("Colour", &bw_fill), ("Rim", &bw_rim), ("Corner", &bw_corner)] {
        let l = Label::new(Some(text));
        l.add_css_class("dim-label");
        row_note.append(&l);
        row_note.append(&w.widget);
        batch_wells.push((l, w.clone()));
    }
    let size_note = Label::new(None);
    size_note.add_css_class("dim-label");
    size_note.set_hexpand(true);
    size_note.set_xalign(0.0);
    size_note.set_wrap(true);
    row_note.append(&size_note);
    body.append(&row_note);

    // --- what it will touch: the survey, kept current while you type ---
    let survey_lbl = Label::new(Some("Choose a source folder."));
    survey_lbl.add_css_class("dim-label");
    survey_lbl.set_xalign(0.0);
    survey_lbl.set_wrap(true);
    body.append(&batch_heading("What it will touch"));
    body.append(&survey_lbl);

    // --- run ---
    let row_go = GBox::new(Orientation::Horizontal, 6);
    let b_dry = Button::with_label("Dry run");
    b_dry.set_tooltip_text(Some(
        "List what WOULD be written, writing nothing. Every image is still opened and framed, so a file that would fail, fails here.",
    ));
    let b_run = Button::with_label("Run");
    b_run.add_css_class("suggested-action");
    let b_stop = Button::with_label("Stop");
    b_stop.set_sensitive(false);
    row_go.append(&b_dry);
    row_go.append(&b_run);
    row_go.append(&b_stop);
    let l_prog = Label::new(None);
    l_prog.add_css_class("dim-label");
    l_prog.set_hexpand(true);
    l_prog.set_xalign(0.0);
    l_prog.set_wrap(true);
    body.append(&row_go);
    // Why Run is greyed out, said in place rather than as a dialog when you
    // press it: no output folder, an originals folder inside the library, a
    // recipe that cannot work yet. Kept current by the ticker.
    let l_why = Label::new(None);
    l_why.add_css_class("warning");
    l_why.set_xalign(0.0);
    l_why.set_wrap(true);
    l_why.set_visible(false);
    body.append(&l_why);

    // --- the files: ONE list, two views ---
    // The grid on the right and the numbered list on the left are two views
    // of one model under one selection: the same files, in the same order,
    // under the same numbers. Picking a file in either shows it in the other.
    // The model is refilled by the ticker below from `plan_items`, so under
    // Cap and Square it holds exactly the files the run would change.
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);
    let before = Rc::new(Cell::new(false));
    // Thumbnails render lazily, for the cells on screen. Each plan is a
    // generation; workers of an older one stop at their next file.
    let render_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let render_tx: RenderTx = Rc::new(RefCell::new(None));

    let files_head = Label::new(Some("Files"));
    files_head.add_css_class("heading");
    files_head.set_xalign(0.0);
    files_head.set_wrap(true);
    let files_view = gtk::ListView::new(Some(selection.clone()), Some(files_factory()));
    let files_scroll = gtk::ScrolledWindow::new();
    files_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    files_scroll.set_vexpand(true);
    files_scroll.set_child(Some(&files_view));

    let grid = gtk::GridView::new(
        Some(selection.clone()),
        Some(grid_factory(before.clone(), render_gen.clone(), render_tx.clone())),
    );
    grid.set_min_columns(2);
    grid.set_max_columns(24);
    let grid_scroll = gtk::ScrolledWindow::new();
    grid_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    grid_scroll.set_child(Some(&grid));
    main_stack.add_titled(&grid_scroll, Some("grid"), "Files");

    let results = ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::None);
    results.add_css_class("boxed-list");
    let res_scroll = gtk::ScrolledWindow::new();
    res_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    res_scroll.set_child(Some(&results));
    results.set_valign(gtk::Align::Start);
    main_stack.add_titled(&res_scroll, Some("results"), "Last run");

    // Above the grid: what it shows, and what to do with a file.
    let head = Label::new(Some("Choose a source folder."));
    head.set_xalign(0.0);
    head.set_wrap(true);
    let fails = Label::new(None);
    fails.add_css_class("error");
    fails.set_xalign(0.0);
    fails.set_visible(false);
    let fail_count = Rc::new(Cell::new(0usize));
    let b_before = ToggleButton::with_label("Before");
    b_before.set_tooltip_text(Some(
        "Show each file as it is now instead of what the run would write. The numbers and the order stay put.",
    ));
    let b_open = Button::with_label("Open folder");
    b_open.set_sensitive(false);
    b_open.set_tooltip_text(Some(
        "Show the selected cover in the file manager, to crop it by hand or replace it.",
    ));
    let switcher = gtk::StackSwitcher::new();
    switcher.set_stack(Some(&main_stack));

    b_before.connect_toggled(clone!(
        #[strong]
        before,
        #[weak]
        store,
        move |b| {
            before.set(b.is_active());
            for i in 0..store.n_items() {
                if let Some(obj) = store.item(i).and_downcast::<glib::BoxedAnyObject>() {
                    paint_cell(&obj.borrow::<GridItem>(), b.is_active());
                }
            }
        }
    ));
    selection.connect_selected_notify(clone!(
        #[weak]
        grid,
        #[weak]
        files_view,
        #[weak]
        b_open,
        move |sel| {
            let pos = sel.selected();
            b_open.set_sensitive(pos != gtk::INVALID_LIST_POSITION);
            if pos == gtk::INVALID_LIST_POSITION {
                return;
            }
            // Only as far as needed: the view you clicked in does not move.
            grid.scroll_to(pos, gtk::ListScrollFlags::NONE, None);
            files_view.scroll_to(pos, gtk::ListScrollFlags::NONE, None);
        }
    ));
    b_open.connect_clicked(clone!(
        #[weak]
        window,
        #[weak]
        selection,
        move |_| {
            let Some(obj) = selection.selected_item().and_downcast::<glib::BoxedAnyObject>() else { return };
            let f = gio::File::for_path(&obj.borrow::<GridItem>().p.path);
            gtk::FileLauncher::new(Some(&f)).open_containing_folder(Some(&window), gio::Cancellable::NONE, |_| {});
        }
    ));

    // Double-click (or Enter) on a grid cell or a list row opens that file in
    // Picker, with the grid's files as Picker's browse list, so ← → step
    // through the same files in the same order.
    let open_at: Rc<dyn Fn(u32)> = {
        let store = store.clone();
        Rc::new(move |pos: u32| {
            let paths: Vec<PathBuf> = (0..store.n_items())
                .filter_map(|i| store.item(i).and_downcast::<glib::BoxedAnyObject>())
                .map(|o| o.borrow::<GridItem>().p.path.clone())
                .collect();
            if (pos as usize) < paths.len() {
                if let Some(f) = open_in_picker.borrow().clone() {
                    f(paths, pos as usize);
                }
            }
        })
    };
    grid.connect_activate(clone!(
        #[strong]
        open_at,
        move |_, pos| open_at(pos)
    ));
    files_view.connect_activate(move |_, pos| open_at(pos));

    // Under the list scope the source button picks the list, not a folder.
    b_src.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        src,
        #[strong]
        list,
        #[weak]
        l_src,
        #[weak]
        dd_scope,
        #[strong]
        shared,
        move |_| {
            let as_list = dd_scope.selected() == 1;
            let dlg = gtk::FileDialog::builder()
                .title(if as_list { "Cover list" } else { "Source folder" })
                .build();
            // Lists come from one place (ndisc's exports), so open there.
            let last = shared.borrow().data.list_dir.clone();
            if let Some(d) = last.filter(|d| as_list && d.is_dir()) {
                dlg.set_initial_folder(Some(&gio::File::for_path(d)));
            }
            let done = clone!(
                #[weak]
                window,
                #[strong]
                src,
                #[strong]
                list,
                #[weak]
                l_src,
                #[strong]
                shared,
                move |res: std::result::Result<gio::File, glib::Error>| {
                    let Ok(f) = res else { return };
                    let Some(p) = f.path() else { return };
                    if !as_list {
                        l_src.set_text(&p.display().to_string());
                        *src.borrow_mut() = Some(p);
                        return;
                    }
                    match load_cover_list(&p) {
                        Ok(l) => {
                            l_src.set_text(&list_readout(&p, &l));
                            {
                                let mut st = shared.borrow_mut();
                                st.data.list_dir = p.parent().map(Path::to_path_buf);
                                let _ = save_data(&st.data);
                            }
                            *list.borrow_mut() = Some((p, l));
                        }
                        Err(e) => {
                            *list.borrow_mut() = None;
                            l_src.set_text("no list");
                            show_error(&window, &format!("{e:#}"));
                        }
                    }
                }
            );
            if as_list {
                dlg.open(Some(&window), gio::Cancellable::NONE, done);
            } else {
                dlg.select_folder(Some(&window), gio::Cancellable::NONE, done);
            }
        }
    ));

    // The output picker. Under "Into the library" the same button picks the
    // originals folder instead, which is remembered.
    b_dst.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        dst,
        #[strong]
        kept,
        #[strong]
        into_lib,
        #[weak]
        l_dst,
        #[strong]
        shared,
        move |_| {
            let lib = into_lib.get();
            let dlg = gtk::FileDialog::builder()
                .title(if lib { "Originals folder" } else { "Output folder" })
                .build();
            dlg.select_folder(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[strong]
                    dst,
                    #[strong]
                    kept,
                    #[weak]
                    l_dst,
                    #[strong]
                    shared,
                    move |res| {
                        let Ok(f) = res else { return };
                        let Some(p) = f.path() else { return };
                        l_dst.set_text(&p.display().to_string());
                        if lib {
                            *kept.borrow_mut() = Some(p.clone());
                            let mut st = shared.borrow_mut();
                            st.data.originals = Some(p);
                            let _ = save_data(&st.data);
                        } else {
                            *dst.borrow_mut() = Some(p);
                        }
                    }
                ),
            );
        }
    ));

    // Put back the last run into the library, from the log in the
    // originals folder. Shown only under "Into the library".
    let b_undo = Button::with_label("Put back last run");
    b_undo.set_tooltip_text(Some(
        "Restore the originals of the most recent run into the library, newest first, from the log in the originals folder. A cover changed since that run is left as it is and named. Press again for the run before.",
    ));
    b_undo.set_visible(false);
    b_undo.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        kept,
        #[weak]
        results,
        #[weak]
        main_stack,
        #[weak]
        l_prog,
        #[strong]
        written,
        #[strong]
        hold_results,
        move |_| {
            let Some(root) = kept.borrow().clone() else {
                show_error(&window, "Choose the originals folder first.");
                return;
            };
            let (_, time, n) = match last_run(&root) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    show_error(&window, &format!("Nothing to put back: {} lists no run that has not been put back already.", root.join(WRITEBACK_LOG).display()));
                    return;
                }
                Err(e) => {
                    show_error(&window, &format!("{e:#}"));
                    return;
                }
            };
            let dlg = gtk::AlertDialog::builder()
                .modal(true)
                .message(format!("Put back the run of {time}?"))
                .detail(format!(
                    "{n} cover{} in the library go back to the originals kept in {}. A cover changed since that run is left as it is, and its original stays kept.",
                    if n == 1 { "" } else { "s" },
                    root.display()
                ))
                .buttons(["Cancel", "Put back"])
                .cancel_button(0)
                .default_button(0)
                .build();
            dlg.choose(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    #[weak]
                    results,
                    #[weak]
                    main_stack,
                    #[weak]
                    l_prog,
                    #[strong]
                    written,
                    #[strong]
                    hold_results,
                    move |res| {
                        if res.ok() != Some(1) {
                            return;
                        }
                        let rep = match undo_last(&root) {
                            Ok(Some(r)) => r,
                            Ok(None) => return,
                            Err(e) => return show_error(&window, &format!("{e:#}")),
                        };
                        while let Some(c) = results.first_child() {
                            results.remove(&c);
                        }
                        for (p, why) in &rep.skipped {
                            let l = Label::new(Some(&format!("{}  \u{2014}  {why}", p.display())));
                            l.set_xalign(0.0);
                            l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                            l.set_margin_start(6);
                            l.add_css_class("error");
                            results.append(&l);
                        }
                        l_prog.set_text(&format!(
                            "put back run {} \u{2014} {} restored{}",
                            rep.run,
                            rep.restored,
                            if rep.skipped.is_empty() { String::new() } else { format!(" \u{b7} {} left as they are", rep.skipped.len()) }
                        ));
                        main_stack.set_visible_child_name("results");
                        if rep.restored > 0 {
                            hold_results.set(true);
                            written.set(written.get() + 1);
                        }
                    }
                ),
            );
        }
    ));

    // Switching the output: the button, its readout, the Run button's look
    // and Put back follow it.
    let set_out = {
        let into_lib = into_lib.clone();
        let dst = dst.clone();
        let kept = kept.clone();
        let b_dst = b_dst.clone();
        let l_dst = l_dst.clone();
        let b_run = b_run.clone();
        let b_undo = b_undo.clone();
        move |lib: bool| {
            into_lib.set(lib);
            b_undo.set_visible(lib);
            if lib {
                b_dst.set_label("Originals\u{2026}");
                b_dst.set_tooltip_text(Some("The folder the replaced originals are copied to, under the same path as in the library, with the log beside them. Not inside the library. Remembered."));
                l_dst.set_text(&kept.borrow().as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "no originals folder".into()));
                b_run.remove_css_class("suggested-action");
                b_run.add_css_class("destructive-action");
            } else {
                b_dst.set_label("Output\u{2026}");
                b_dst.set_tooltip_text(Some("Where the results go. Never the source folder — your originals are not touched."));
                l_dst.set_text(&dst.borrow().as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "no output folder".into()));
                b_run.remove_css_class("destructive-action");
                b_run.add_css_class("suggested-action");
            }
        }
    };
    t_lib.connect_toggled(move |t| set_out(t.is_active()));
    // Cover and Fit cannot go into the library: the toggle greys out, and
    // choosing one of them while it is on goes back to a folder.
    dd_frame.connect_selected_notify(clone!(
        #[weak]
        t_lib,
        #[weak]
        t_folder,
        move |dd| {
            let keeps = framing_at(dd.selected()).keeps_file();
            if !keeps && t_lib.is_active() {
                t_folder.set_active(true);
            }
            t_lib.set_sensitive(keeps);
        }
    ));
    t_lib.set_sensitive(framing_at(dd_frame.selected()).keeps_file());

    // Switching scope swaps what the source row means. Folder → the picker is
    // live. Published → it is replaced by a read-only readout of the manifest
    // (count + library root), because there is nothing to pick: the set is
    // ndisc's, not yours. Loaded HERE so a broken manifest is a plain message
    // now, not a surprise at run.
    {
        dd_scope.connect_selected_notify(clone!(
            #[strong]
            manifest,
            #[strong]
            list,
            #[strong]
            src,
            #[weak]
            b_src,
            #[weak]
            l_src,
            #[weak]
            e_match,
            move |dd| {
                *src.borrow_mut() = None;
                if dd.selected() == 1 {
                    // A list is picked by hand; one already loaded stays.
                    *manifest.borrow_mut() = None;
                    b_src.set_label("List\u{2026}");
                    b_src.set_tooltip_text(Some(
                        "A text file, one release folder per line. ndisc's Export list (Local covers vs Blossom) is this format.",
                    ));
                    b_src.set_sensitive(true);
                    l_src.set_text(&match list.borrow().as_ref() {
                        Some((p, l)) => list_readout(p, l),
                        None => "no list".to_string(),
                    });
                    return;
                }
                b_src.set_label("Source\u{2026}");
                b_src.set_tooltip_text(Some("A folder of artwork. Searched recursively."));
                // Label files are not called cover.*: the Labels scope takes
                // every image in _labels, so the "cover" filter steps aside
                // there and comes back when you leave.
                if dd.selected() == 3 {
                    if e_match.text() == "cover" {
                        e_match.set_text("");
                    }
                } else if e_match.text().is_empty() {
                    e_match.set_text("cover");
                }
                if dd.selected() == 2 || dd.selected() == 3 {
                    let loaded = published_manifest_path()
                        .ok_or_else(|| anyhow::anyhow!("published.json is gone"))
                        .and_then(|p| load_manifest(&p));
                    match loaded {
                        Ok(m) => {
                            if dd.selected() == 3 {
                                let dir = m.library_root.join(LABELS_DIR);
                                l_src.set_text(&if dir.is_dir() {
                                    dir.display().to_string()
                                } else {
                                    format!("no {LABELS_DIR} folder yet under {}", m.library_root.display())
                                });
                            } else {
                                l_src.set_text(&format!(
                                    "{} releases · {}",
                                    m.releases.len(),
                                    m.library_root.display()
                                ));
                            }
                            b_src.set_sensitive(false);
                            *manifest.borrow_mut() = Some(m);
                        }
                        Err(e) => {
                            l_src.set_text(&format!("{e:#}"));
                            b_src.set_sensitive(false);
                            *manifest.borrow_mut() = None;
                        }
                    }
                } else {
                    *manifest.borrow_mut() = None;
                    // The folder was cleared above, so the readout and the
                    // state agree: a "no source folder" label over a still-set
                    // path is a lie.
                    b_src.set_sensitive(true);
                    l_src.set_text("no source folder");
                }
            }
        ));
    }

    // The recipe's size is the canvas size — one control, not a second copy of
    // it that can disagree with what you are looking at.
    // Watching the SAME dropdown, rather than holding a copy of the size that
    // could drift out of step with the canvas you are looking at.
    //
    // The size is read from the DROPDOWN, not from `canvas` — GTK runs handlers
    // in connection order, and this one is connected before the handler that
    // writes `canvas`, so reading the cell here would render the size you just
    // moved away from.
    let note_from = |sel: u32, frame: u32| {
        let c = sane_canvas(
            CANVAS_SIZES
                .get(sel as usize)
                .copied()
                .unwrap_or(CANVAS_DEFAULT),
        );
        if frame == 2 {
            format!("\u{2192} at most {c} px, same format")
        } else if frame == 3 {
            format!("\u{2192} square, at most {c} px, same format")
        } else if frame == 4 {
            format!("\u{2192} padded square, at most {c} px, same format")
        } else if frame == 5 {
            "\u{2192} JPEG, same size".to_string()
        } else {
            format!("\u{2192} {c}\u{d7}{c} PNG")
        }
    };
    size_note.set_text(&note_from(size_dd.selected(), 0));
    size_dd.connect_selected_notify(clone!(
        #[weak(rename_to = note)]
        size_note,
        #[weak]
        dd_frame,
        move |dd| note.set_text(&note_from(dd.selected(), dd_frame.selected()))
    ));
    dd_frame.connect_selected_notify(clone!(
        #[weak(rename_to = note)]
        size_note,
        #[weak]
        size_dd,
        move |dd| note.set_text(&note_from(size_dd.selected(), dd.selected()))
    ));

    // Where the images come from — folder or manifest. Shared by Run, Preview,
    // the survey and the samples, so none of them can disagree about the set.
    // `scope_now` says why not as a plain string; `resolve_scope` (the buttons)
    // shows that string as a dialog.
    let scope_now: Rc<dyn Fn() -> std::result::Result<Scope, String>> = {
        let dd_scope = dd_scope.clone();
        let dd_frame = dd_frame.clone();
        let manifest = manifest.clone();
        let list = list.clone();
        let src = src.clone();
        Rc::new(move || {
            if dd_scope.selected() == 1 {
                // The framing picks the lines: Cap takes ncover:cap, Square
                // ncover:square. So the scope follows the framing dropdown.
                return match list.borrow().as_ref() {
                    Some((_, l)) => Ok(Scope::list(l, framing_at(dd_frame.selected()).job())),
                    None => Err("Choose a cover list.".into()),
                };
            }
            if dd_scope.selected() == 3 {
                return match manifest.borrow().as_ref() {
                    Some(m) => {
                        let dir = m.library_root.join(LABELS_DIR);
                        if dir.is_dir() {
                            Ok(Scope::folder(dir))
                        } else {
                            Err(format!(
                                "No {LABELS_DIR} folder under {} yet. ndisc keeps the label art there once it has filled it.",
                                m.library_root.display()
                            ))
                        }
                    }
                    None => Err("The library root comes from ndisc's published.json, which could not be read.".into()),
                };
            }
            if dd_scope.selected() == 2 {
                match manifest.borrow().as_ref() {
                    Some(m) => Ok(Scope::published(m)),
                    None => Err("The published discography could not be read. Re-select the scope, or point ndisc at Export.".into()),
                }
            } else {
                match src.borrow().clone() {
                    Some(s) => Ok(Scope::folder(s)),
                    None => Err("Choose a source folder.".into()),
                }
            }
        })
    };
    let resolve_scope: Rc<dyn Fn() -> Option<Scope>> = {
        let window = window.clone();
        let scope_now = scope_now.clone();
        Rc::new(move || scope_now().map_err(|e| show_error(&window, &e)).ok())
    };

    // The recipe as currently dialled in. The disc fill resolves from the picked
    // colours ONCE here, so every file in a run gets the same fill even if you
    // pick while it runs — and a Preview shows exactly that fill.
    let recipe_now: Rc<dyn Fn() -> std::result::Result<Recipe, String>> = {
        let canvas = canvas.clone();
        let dd_frame = dd_frame.clone();
        let dd_disc = dd_disc.clone();
        let dd_pad = dd_pad.clone();
        let (bw_fill, bw_rim, bw_corner) = (bw_fill.clone(), bw_rim.clone(), bw_corner.clone());
        Rc::new(move || {
            let disc = match dd_disc.selected() {
                0 => None,
                1 => Some(OuterFill::Alpha),
                2 => Some(OuterFill::White),
                3 => Some(OuterFill::Solid(bw_fill.get())),
                _ => Some(OuterFill::Gradient { inner: bw_rim.get(), outer: bw_corner.get() }),
            };
            let framing = framing_at(dd_frame.selected());
            if let Framing::Pad(_) = framing {
                let fill = match dd_pad.selected() {
                    0 => PadFill::Edge,
                    1 => PadFill::Solid(Rgb { r: 255, g: 255, b: 255 }),
                    2 => PadFill::Solid(Rgb { r: 0, g: 0, b: 0 }),
                    _ => PadFill::Solid(bw_fill.get()),
                };
                // The disc dropdown is hidden under Pad; whatever it says
                // does not apply.
                return Ok(Recipe { canvas: canvas.get(), framing: Framing::Pad(fill), disc: None });
            }
            if framing == Framing::Convert {
                // The disc dropdown is hidden under Convert, as under Pad.
                return Ok(Recipe { canvas: canvas.get(), framing, disc: None });
            }
            if framing == Framing::Cap && disc.is_some() {
                return Err("Cap keeps each image's own shape, and a disc needs a square. Choose No disc to cap.".into());
            }
            if framing == Framing::Square && disc.is_some() {
                return Err("Square keeps the file's own format, which has no room for a disc's transparent corners. Choose No disc to square.".into());
            }
            Ok(Recipe { canvas: canvas.get(), framing, disc })
        })
    };
    let resolve_recipe: Rc<dyn Fn() -> Option<Recipe>> = {
        let window = window.clone();
        let recipe_now = recipe_now.clone();
        Rc::new(move || recipe_now().map_err(|e| show_error(&window, &e)).ok())
    };

    // Start a run that has passed every check. `lib`: into the library, with
    // the originals kept under `o_root`; otherwise into the output folder
    // `o_root`.
    let launch: Rc<dyn Fn(bool, bool, Scope, Recipe, PathBuf)> = {
        let stop = stop.clone();
        let e_match = e_match.clone();
        let results = results.clone();
        let main_stack = main_stack.clone();
        let l_prog = l_prog.clone();
        let b_dry = b_dry.clone();
        let b_run = b_run.clone();
        let b_stop = b_stop.clone();
        let written = written.clone();
        let hold_results = hold_results.clone();
        Rc::new(move |dry: bool, lib: bool, scope: Scope, recipe: Recipe, o_root: PathBuf| {
            let needle = e_match.text().to_string();
            let left_why = if recipe.framing.squares() {
                "already square"
            } else if recipe.framing == Framing::Convert {
                "not a PNG"
            } else {
                "already within the cap"
            };

            while let Some(c) = results.first_child() {
                results.remove(&c);
            }
            main_stack.set_visible_child_name("results");
            l_prog.set_text("scanning…");
            stop.store(false, Ordering::Relaxed);
            b_dry.set_sensitive(false);
            b_run.set_sensitive(false);
            b_stop.set_sensitive(true);

            let (tx, rx) = async_channel::unbounded::<BatchMsg>();
            let worker_stop = stop.clone();
            let strip = scope.strip.clone();
            std::thread::spawn(move || {
                // Discovery is on the worker too: walking a music library is
                // thousands of directories (one per release, under published
                // scope), and a frozen window during the "scanning…" step is
                // still a frozen window. `find_in_scope` is the walk the
                // survey counted, so the Run button's number is this set.
                let (files, unreadable) = find_in_scope(&scope, &needle);
                for (root, e) in unreadable {
                    // One unreadable release dir is not fatal to the run.
                    let _ = tx.send_blocking(BatchMsg::One {
                        rel: root.display().to_string(),
                        result: Err(e),
                    });
                }
                let _ = tx.send_blocking(BatchMsg::Total(files.len()));

                // Each file's place is its FULL path under the scope's root,
                // so two releases with the same title under two artists are
                // two places. A file not under the root has no place and is
                // refused: falling back to its absolute path would make
                // `o_root.join` return the source itself.
                let rels: Vec<std::result::Result<PathBuf, String>> =
                    files.iter().map(|f| rel_under(f, &strip)).collect();
                // Destinations are planned for the whole set before anything
                // is written, so two sources can never share an output name.
                // Planned over the placeable files and matched back by
                // position, never looked up by name.
                let dests: Vec<std::result::Result<PathBuf, String>> = if lib {
                    // Into the library, the place is the rel itself: the
                    // source is written where it is, its original kept there.
                    rels.clone()
                } else {
                    let placeable: Vec<PathBuf> = rels.iter().filter_map(|r| r.as_ref().ok().cloned()).collect();
                    let mut planned = plan_for(&placeable, recipe).into_iter();
                    rels.iter()
                        .map(|r| match r {
                            Ok(_) => planned.next().unwrap_or_else(|| Err("not planned".into())),
                            Err(e) => Err(e.clone()),
                        })
                        .collect()
                };
                let wb = if lib {
                    match WriteBack::start(&o_root) {
                        Ok(w) => Some(w),
                        Err(e) => {
                            let _ = tx.send_blocking(BatchMsg::One {
                                rel: o_root.display().to_string(),
                                result: Err(format!("{e:#}")),
                            });
                            let _ = tx.send_blocking(BatchMsg::Done { ok: 0, failed: 1, left: 0, stopped: true });
                            return;
                        }
                    }
                } else {
                    None
                };

                let (mut ok, mut failed, mut left) = (0usize, 0usize, 0usize);
                let mut stopped = false;
                for ((f, rel), dest) in files.iter().zip(rels).zip(dests) {
                    if worker_stop.load(Ordering::Relaxed) {
                        stopped = true;
                        break;
                    }
                    let rel = rel.unwrap_or_else(|_| f.clone());
                    let result = dest.and_then(|d| {
                        match &wb {
                            Some(wb) => wb.one(f, &d, recipe, dry),
                            None => batch_one(f, &o_root.join(d), recipe, dry),
                        }
                        .map_err(|e| format!("{e:#}")) // {:#} = the whole context chain
                    });
                    match &result {
                        Ok(Some(_)) => ok += 1,
                        Ok(None) => left += 1,
                        Err(_) => failed += 1,
                    }
                    let _ = tx.send_blocking(BatchMsg::One {
                        rel: rel.display().to_string(),
                        result,
                    });
                }
                let _ = tx.send_blocking(BatchMsg::Done { ok, failed, left, stopped });
            });

            glib::spawn_future_local(clone!(
                #[weak]
                results,
                #[weak]
                l_prog,
                #[weak]
                b_dry,
                #[weak]
                b_run,
                #[weak]
                b_stop,
                #[strong]
                written,
                #[strong]
                hold_results,
                async move {
                    let mut total = 0usize;
                    let mut seen = 0usize;
                    let mut failed = 0usize;
                    let mut rows = 0usize;
                    while let Ok(msg) = rx.recv().await {
                        match msg {
                            BatchMsg::Total(n) => {
                                total = n;
                                if n == 0 {
                                    l_prog.set_text("nothing matched");
                                }
                            }
                            BatchMsg::One { rel, result } => {
                                seen += 1;
                                let bad = result.is_err();
                                if bad {
                                    failed += 1;
                                }
                                // Failures ALWAYS get a row. Successes get one
                                // until the list is full — you need to see what a
                                // dry run would write, but you do not need to read
                                // 12,000 of them.
                                // Files Cap leaves alone get no row: in a
                                // library that is most of them, and the
                                // summary counts them.
                                if matches!(result, Ok(None)) {
                                } else if bad || rows < RESULT_ROWS {
                                    let l = Label::new(Some(&match &result {
                                        Ok(None) => unreachable!(),
                                        Ok(Some(_)) if lib => format!(
                                            "{rel}  \u{2192}  {}, original kept",
                                            if dry { "would be replaced" } else { "replaced" }
                                        ),
                                        Ok(Some(d)) => format!(
                                            "{}  →  {}",
                                            rel,
                                            d.file_name()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("?")
                                        ),
                                        Err(e) => format!("{rel}  —  {e}"),
                                    }));
                                    l.set_xalign(0.0);
                                    l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                                    l.set_margin_start(6);
                                    l.set_margin_end(6);
                                    if bad {
                                        l.add_css_class("error");
                                    } else {
                                        l.add_css_class("dim-label");
                                    }
                                    results.append(&l);
                                    rows += 1;
                                }
                                if seen % 16 == 0 || seen == total {
                                    l_prog.set_text(&format!(
                                        "{seen} / {total}{}",
                                        if failed > 0 {
                                            format!(" · {failed} failed")
                                        } else {
                                            String::new()
                                        }
                                    ));
                                }
                            }
                            BatchMsg::Done { ok, failed, left, stopped } => {
                                let verb = if stopped { "stopped" } else { "done" };
                                l_prog.set_text(&format!(
                                    "{verb} — {ok} {}{}{}",
                                    match (lib, dry) {
                                        (true, true) => "would be replaced in the library, originals kept",
                                        (true, false) => "replaced in the library, originals kept",
                                        (false, true) => "would be written",
                                        (false, false) => "written",
                                    },
                                    if left > 0 {
                                        format!(" · {left} {left_why}, left alone")
                                    } else {
                                        String::new()
                                    },
                                    if failed > 0 {
                                        format!(" · {failed} failed")
                                    } else {
                                        String::new()
                                    }
                                ));
                                // Say what the list is NOT showing. A quiet cap
                                // reads as "that was everything".
                                if ok > rows.saturating_sub(failed) {
                                    let l = Label::new(Some(&format!(
                                        "… and {} more (list caps at {RESULT_ROWS}; every failure is shown)",
                                        ok - rows.saturating_sub(failed)
                                    )));
                                    l.set_xalign(0.0);
                                    l.add_css_class("dim-label");
                                    l.set_margin_start(6);
                                    results.append(&l);
                                }
                                b_dry.set_sensitive(true);
                                b_run.set_sensitive(true);
                                b_stop.set_sensitive(false);
                                if lib && !dry && ok > 0 {
                                    // Files in the library changed: recount,
                                    // but keep this run's results on screen.
                                    hold_results.set(true);
                                    written.set(written.get() + 1);
                                }
                                break;
                            }
                        }
                    }
                }
            ));
        })
    };

    // Dry run and Run: check everything, then launch. A real run into the
    // library asks first, saying what it will replace and where the
    // originals go.
    let run = {
        let window = window.clone();
        let dst = dst.clone();
        let kept = kept.clone();
        let into_lib = into_lib.clone();
        let resolve_scope = resolve_scope.clone();
        let resolve_recipe = resolve_recipe.clone();
        let launch = launch.clone();
        let b_run = b_run.clone();
        let b_dry = b_dry.clone();
        let b_stop = b_stop.clone();
        let stop = stop.clone();
        let l_why = l_why.clone();
        let e_match = e_match.clone();
        let dd_scope = dd_scope.clone();
        Rc::new(move |dry: bool| {
            let lib = into_lib.get();
            let root = if lib { kept.borrow().clone() } else { dst.borrow().clone() };
            let Some(root) = root else {
                show_error(&window, if lib { "Choose the folder the originals are kept in." } else { "Choose an output folder." });
                return;
            };
            let Some(scope) = resolve_scope() else { return };
            let guard = if lib {
                guard_originals(&scope.guard_root, &root)
            } else {
                guard_batch(&scope.guard_root, &root)
            };
            if let Err(e) = guard {
                show_error(&window, &format!("{e}"));
                return;
            }
            let Some(recipe) = resolve_recipe() else { return };
            if lib && !recipe.framing.keeps_file() {
                show_error(&window, "Only Cap, Square, Pad and Convert write into the library. Cover and Fit write a PNG under another name, which would leave ndisc pointing at the old file.");
                return;
            }
            if !lib || dry {
                launch(dry, lib, scope, recipe, root);
                return;
            }
            // What the files are called: a list may hold covers or label art.
            let noun = match dd_scope.selected() {
                3 => "label image",
                1 => "image",
                _ => "cover",
            };
            let kept_line = format!(
                "Its original is copied first to the same place under {}, and every swap is \
                 logged there in {WRITEBACK_LOG}. One whose original is already kept is \
                 refused. Put back last run restores them.",
                root.display()
            );
            let ask = {
                let window = window.clone();
                let launch = launch.clone();
                move |title: String, detail: String, verb: &str, scope: Scope, root: PathBuf| {
                    let dlg = gtk::AlertDialog::builder()
                        .modal(true)
                        .message(title)
                        .detail(detail)
                        .buttons(["Cancel", verb])
                        .cancel_button(0)
                        .default_button(0)
                        .build();
                    dlg.choose(Some(&window), gio::Cancellable::NONE, move |res| {
                        if res.ok() == Some(1) {
                            launch(false, true, scope, recipe, root);
                        }
                    });
                }
            };
            if recipe.framing != Framing::Convert {
                // "Run (10 of 241 to square)" → "10".
                let label = b_run.label().map(|s| s.to_string()).unwrap_or_default();
                let n = label.strip_prefix("Run (").and_then(|s| s.split(' ').next()).unwrap_or("the").to_string();
                let s = if n == "1" { "" } else { "s" };
                let detail = format!(
                    "Each {noun} under {} is replaced where it is, in its own name and format. {kept_line}",
                    scope.guard_root.display()
                );
                ask(format!("Replace {n} {noun}{s} in the library?"), detail, "Replace", scope, root);
                return;
            }

            // Convert. The Run button counts PNGs, but one with transparent
            // areas is refused, and only decoding it tells. So look first,
            // off the UI thread, and ask with the number the run will write.
            // Stop is live meanwhile, which also keeps the ticker away.
            stop.store(false, Ordering::Relaxed);
            b_dry.set_sensitive(false);
            b_run.set_sensitive(false);
            b_stop.set_sensitive(true);
            l_why.set_text("Checking which PNGs can become JPEGs\u{2026}");
            l_why.set_visible(true);
            let needle = e_match.text().to_string();
            let (tx, rx) = async_channel::bounded(1);
            let halt = stop.clone();
            let kept_root = root.clone();
            std::thread::spawn(move || {
                let (files, _) = find_in_scope(&scope, &needle);
                let t = convert_tally(&files, &scope.strip, &kept_root, recipe, RENDER_WORKERS, &halt);
                let _ = tx.send_blocking((scope, t));
            });
            glib::spawn_future_local(clone!(
                #[strong]
                window,
                #[weak]
                b_stop,
                async move {
                    let answer = rx.recv().await;
                    // The ticker takes the buttons and the line back from here.
                    b_stop.set_sensitive(false);
                    let Ok((scope, Some(t))) = answer else { return };
                    let refused = refusal_words(t);
                    if t.write == 0 {
                        show_error(&window, &format!("Nothing here can be converted. {refused}"));
                        return;
                    }
                    let s = if t.write == 1 { "" } else { "s" };
                    let detail = format!(
                        "{refused}{}Each becomes a JPEG of the same pixels beside its PNG under {}, and the PNG is \
                         removed: cover.png becomes cover.jpg, so rescan the library in ndisc after. {kept_line}",
                        if refused.is_empty() { "" } else { "\n\n" },
                        scope.guard_root.display()
                    );
                    ask(format!("Convert {} {noun}{s} in the library?", t.write), detail, "Convert", scope, root);
                }
            ));
        })
    };

    b_dry.connect_clicked(clone!(
        #[strong]
        run,
        move |_| run(true)
    ));
    b_run.connect_clicked(clone!(
        #[strong]
        run,
        move |_| run(false)
    ));
    b_stop.connect_clicked(clone!(
        #[strong]
        stop,
        move |_| stop.store(true, Ordering::Relaxed)
    ));

    // The controls scroll if the window is short; the Files list takes the
    // rest of the column and scrolls on its own.
    let controls = gtk::ScrolledWindow::new();
    controls.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    controls.set_propagate_natural_height(true);
    body.set_margin_end(6); // room for the scrollbar
    controls.set_child(Some(&body));
    let side = GBox::new(Orientation::Vertical, 8);
    side.set_size_request(460, -1);
    side.set_hexpand(false);
    side.set_vexpand(true);
    side.append(&controls);
    side.append(&files_head);
    side.append(&files_scroll);

    let bar = GBox::new(Orientation::Horizontal, 8);
    let gap = GBox::new(Orientation::Horizontal, 0);
    gap.set_hexpand(true);
    bar.append(&switcher);
    bar.append(&gap);
    bar.append(&b_undo);
    bar.append(&b_before);
    bar.append(&b_open);
    let main = GBox::new(Orientation::Vertical, 8);
    main.set_hexpand(true);
    main.append(&bar);
    main.append(&head);
    main.append(&fails);
    main.append(&l_prog);
    main.append(&main_stack);

    let page = GBox::new(Orientation::Horizontal, 12);
    page.set_margin_top(12);
    page.set_margin_bottom(12);
    page.set_margin_start(12);
    page.set_margin_end(12);
    page.append(&side);
    page.append(&Separator::new(Orientation::Vertical));
    page.append(&main);

    // ---------- keeping the survey and the sample current ----------
    //
    // One ticker rather than a handler per control. Every input the survey
    // reads is gathered into `scope_key`, and every input the sample reads
    // into `sample_key` (the scope key plus the resolved recipe, which
    // includes the picked colours — changes that fire no signal here). A key
    // that differs from what is on screen and has held for one tick is
    // applied: that is the debounce, so typing a filter walks the tree once
    // it pauses, not per keystroke. Nothing on screen can be stale for more
    // than a tick or two, because nothing can change without changing a key.
    // Put a plan on screen: refill the one model both views read, and start
    // a new render generation for its thumbnails. `None` clears it.
    let show_plan: Rc<dyn Fn(Vec<GridItem>, Option<Recipe>)> = {
        let store = store.clone();
        let render_gen = render_gen.clone();
        let render_tx = render_tx.clone();
        let before = before.clone();
        let fails = fails.clone();
        let fail_count = fail_count.clone();
        Rc::new(move |items: Vec<GridItem>, recipe: Option<Recipe>| {
            let g = render_gen.fetch_add(1, Ordering::Relaxed) + 1;
            // Dropping the old sender ends the old workers once they look.
            *render_tx.borrow_mut() = None;
            fail_count.set(0);
            fails.set_visible(false);
            if let Some(recipe) = recipe {
                let (req_tx, req_rx) = async_channel::unbounded::<(u32, PathBuf)>();
                let (res_tx, res_rx) = async_channel::unbounded::<(u32, Review)>();
                for _ in 0..RENDER_WORKERS {
                    let (rx, tx, gen) = (req_rx.clone(), res_tx.clone(), render_gen.clone());
                    std::thread::spawn(move || {
                        while let Ok((pos, path)) = rx.recv_blocking() {
                            if gen.load(Ordering::Relaxed) != g {
                                return;
                            }
                            // `review_one` renders through `batch_render`,
                            // the function the run writes from.
                            if tx.send_blocking((pos, review_one(&path, recipe, GRID_PX))).is_err() {
                                return;
                            }
                        }
                    });
                }
                *render_tx.borrow_mut() = Some(req_tx);
                let render_gen = render_gen.clone();
                glib::spawn_future_local(clone!(
                    #[weak]
                    store,
                    #[strong]
                    before,
                    #[weak]
                    fails,
                    #[strong]
                    fail_count,
                    async move {
                        while let Ok((pos, rv)) = res_rx.recv().await {
                            if render_gen.load(Ordering::Relaxed) != g {
                                return;
                            }
                            let Some(obj) = store.item(pos).and_downcast::<glib::BoxedAnyObject>() else { continue };
                            let it = obj.borrow::<GridItem>();
                            if it.gen != g {
                                continue;
                            }
                            if rv.after.is_err() {
                                fail_count.set(fail_count.get() + 1);
                                fails.set_text(&format!(
                                    "{} would fail (of those shown so far) \u{2014} hover the cell for why",
                                    fail_count.get()
                                ));
                                fails.set_visible(true);
                            }
                            let tex = |r: std::result::Result<(ThumbBytes, (i32, i32)), String>| {
                                r.map(|(t, d)| (thumb_texture(t), d))
                            };
                            *it.shots.borrow_mut() = Some([tex(rv.before), tex(rv.after)]);
                            paint_cell(&it, before.get());
                        }
                    }
                ));
            }
            let items: Vec<glib::BoxedAnyObject> = items
                .into_iter()
                .map(|mut it| {
                    it.gen = g;
                    glib::BoxedAnyObject::new(it)
                })
                .collect();
            store.splice(0, store.n_items(), &items);
        })
    };

    let survey_gen = Rc::new(Cell::new(0u64));
    let sample_gen = Rc::new(Cell::new(0u64));
    let shown_scope: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let pending_scope: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let shown_sample: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let pending_sample: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let survey_now: Rc<RefCell<Option<(Survey, PathBuf)>>> = Rc::new(RefCell::new(None));
    let is_folder = {
        let dd_scope = dd_scope.clone();
        move || dd_scope.selected() == 0
    };
    // What a list run leaves out, for the survey line ("247 to square · …").
    let list_left_out = {
        let dd_scope = dd_scope.clone();
        let dd_frame = dd_frame.clone();
        let list = list.clone();
        move || -> String {
            if dd_scope.selected() != 1 {
                return String::new();
            }
            match list.borrow().as_ref() {
                Some((_, l)) => l.left_out(framing_at(dd_frame.selected()).job()),
                None => String::new(),
            }
        }
    };
    let scope_key = {
        let dd_scope = dd_scope.clone();
        let dd_frame = dd_frame.clone();
        let src = src.clone();
        let manifest = manifest.clone();
        let list = list.clone();
        let e_match = e_match.clone();
        let written = written.clone();
        move || {
            // Under a list the framing chooses the lines, so it is part of
            // the scope; elsewhere a framing change must not re-walk.
            let lines = if dd_scope.selected() == 1 {
                format!(
                    "{:?}|{:?}",
                    list.borrow().as_ref().map(|(p, _)| p.clone()),
                    framing_at(dd_frame.selected()).job()
                )
            } else {
                String::new()
            };
            // `written` last: an Overwrite in Picker changed a file on disk,
            // so every count and every cell may be wrong now.
            format!(
                "{}|{:?}|{}|{}|{}|{}",
                dd_scope.selected(),
                src.borrow(),
                manifest.borrow().is_some(),
                lines,
                e_match.text(),
                written.get()
            )
        }
    };
    // Whether a run could start now, and if not, why: the checks Run makes,
    // made ahead of time. A scope that is not chosen yet already says so in
    // the survey line, so it greys the buttons without a second sentence.
    let why_not = {
        let into_lib = into_lib.clone();
        let kept = kept.clone();
        let dst = dst.clone();
        let scope_now = scope_now.clone();
        let recipe_now = recipe_now.clone();
        move || -> Option<String> {
            let scope = match scope_now() {
                Ok(s) => s,
                Err(_) => return Some(String::new()),
            };
            let lib = into_lib.get();
            let root = if lib { kept.borrow().clone() } else { dst.borrow().clone() };
            let Some(root) = root else {
                return Some(
                    if lib { "Choose the folder the originals are kept in." } else { "Choose an output folder." }.into(),
                );
            };
            let guard = if lib {
                guard_originals(&scope.guard_root, &root)
            } else {
                guard_batch(&scope.guard_root, &root)
            };
            if let Err(e) = guard {
                return Some(e.to_string());
            }
            match recipe_now() {
                Err(e) => Some(e),
                Ok(r) if lib && !r.framing.keeps_file() => {
                    Some("Only Cap, Square, Pad and Convert write into the library.".into())
                }
                Ok(_) => None,
            }
        }
    };
    let b_dry_t = b_dry.clone();
    let b_stop_t = b_stop.clone();
    let page_w = page.downgrade();
    glib::timeout_add_local(std::time::Duration::from_millis(300), move || {
        let Some(page) = page_w.upgrade() else {
            return glib::ControlFlow::Break;
        };
        // Another page showing: nobody is looking. A run in flight (Stop is
        // live only then): it owns the CPU.
        if !page.is_mapped() || b_stop_t.is_sensitive() {
            return glib::ControlFlow::Continue;
        }
        let why = why_not();
        b_run.set_sensitive(why.is_none());
        b_dry_t.set_sensitive(why.is_none());
        let shown = why.unwrap_or_default();
        l_why.set_visible(!shown.is_empty());
        if l_why.text() != shown {
            l_why.set_text(&shown);
        }
        // Show only the wells the recipe uses.
        let (fill_on, grad_on) = if dd_pad.is_visible() {
            (dd_pad.selected() == 3, false)
        } else if dd_disc.is_visible() {
            (dd_disc.selected() == 3, dd_disc.selected() == 4)
        } else {
            (false, false)
        };
        for (i, (l, w)) in batch_wells.iter().enumerate() {
            let on = if i == 0 { fill_on } else { grad_on };
            l.set_visible(on);
            w.widget.set_visible(on);
        }
        let skey = scope_key();
        if shown_scope.borrow().as_ref() != Some(&skey) {
            // The count on the button is about to be wrong; stop promising it.
            b_run.set_label("Run");
            if pending_scope.borrow().as_ref() != Some(&skey) {
                *pending_scope.borrow_mut() = Some(skey);
                return glib::ControlFlow::Continue;
            }
            *shown_scope.borrow_mut() = Some(skey.clone());
            *survey_now.borrow_mut() = None;
            *shown_sample.borrow_mut() = None;
            let g = survey_gen.get() + 1;
            survey_gen.set(g);
            let scope = match scope_now() {
                Ok(s) => s,
                Err(e) => {
                    survey_lbl.set_text(&e);
                    show_plan(Vec::new(), None);
                    head.set_text(&e);
                    files_head.set_text("Files");
                    return glib::ControlFlow::Continue;
                }
            };
            survey_lbl.set_text("looking…");
            // Prime the sample's debounce: when the survey lands, the sample
            // for the recipe as it is NOW renders on the next tick.
            *pending_sample.borrow_mut() = Some(format!("{skey}|{:?}", recipe_now()));
            let needle = e_match.text().to_string();
            let strip = scope.strip.clone();
            let (tx, rx) = async_channel::bounded::<Survey>(1);
            let walk_needle = needle.clone();
            std::thread::spawn(move || {
                let _ = tx.send_blocking(survey_batch(&scope, &walk_needle));
            });
            let what = if is_folder() { "folder" } else { "release" };
            let left_out = list_left_out();
            glib::spawn_future_local(clone!(
                #[strong]
                survey_gen,
                #[strong]
                survey_now,
                #[weak]
                survey_lbl,
                #[weak]
                b_run,
                async move {
                    let Ok(s) = rx.recv().await else { return };
                    if survey_gen.get() != g {
                        return; // the scope or filter moved on while we walked
                    }
                    show_survey(&s, what, &needle, &survey_lbl);
                    if !left_out.is_empty() {
                        survey_lbl.set_text(&format!(
                            "{} \u{b7} not in this run: {left_out}",
                            survey_lbl.text()
                        ));
                    }
                    b_run.set_label(&format!(
                        "Run ({} file{})",
                        s.total,
                        if s.total == 1 { "" } else { "s" }
                    ));
                    *survey_now.borrow_mut() = Some((s, strip));
                }
            ));
            return glib::ControlFlow::Continue;
        }

        // The survey is current. Is the plan — what the grid shows?
        if survey_now.borrow().is_none() {
            return glib::ControlFlow::Continue; // still walking
        }
        let recipe = recipe_now();
        let rkey = format!("{skey}|{recipe:?}");
        if shown_sample.borrow().as_ref() == Some(&rkey) {
            return glib::ControlFlow::Continue;
        }
        if pending_sample.borrow().as_ref() != Some(&rkey) {
            *pending_sample.borrow_mut() = Some(rkey);
            return glib::ControlFlow::Continue;
        }
        *shown_sample.borrow_mut() = Some(rkey);
        let g = sample_gen.get() + 1;
        sample_gen.set(g);
        let (files, names, strip, total) = {
            let b = survey_now.borrow();
            let (sv, strip) = b.as_ref().unwrap();
            (sv.files.clone(), sv.names.clone(), strip.clone(), sv.total)
        };
        let recipe = match recipe {
            Ok(r) => r,
            Err(e) => {
                show_plan(Vec::new(), None);
                head.set_text(&e);
                return glib::ControlFlow::Continue;
            }
        };
        if total == 0 {
            show_plan(Vec::new(), None);
            head.set_text("Nothing to show.");
            return glib::ControlFlow::Continue;
        }
        head.set_text("reading sizes\u{2026}");
        let (tx, rx) = async_channel::bounded::<Vec<Planned>>(1);
        std::thread::spawn(move || {
            // Headers only: ordering a few thousand covers is quick.
            let _ = tx.send_blocking(plan_items(&files, &names, recipe));
        });
        let show_plan = show_plan.clone();
        glib::spawn_future_local(clone!(
            #[strong]
            sample_gen,
            #[weak]
            head,
            #[weak]
            b_run,
            #[weak]
            files_head,
            #[weak]
            main_stack,
            #[strong]
            hold_results,
            async move {
                let Ok(plan) = rx.recv().await else { return };
                if sample_gen.get() != g {
                    return;
                }
                let n = plan.len();
                let c = recipe.canvas;
                let rest = total - n;
                let (text, run) = match recipe.framing {
                    Framing::Square if n == 0 => (
                        format!("All {total} are already square. Square would write nothing."),
                        format!("Run (0 of {total} to square)"),
                    ),
                    Framing::Square => (
                        format!(
                            "{n} of {total} would be cropped to their centre and held to {c} px, the most cropped first \u{b7} {rest} already square, left alone"
                        ),
                        format!("Run ({n} of {total} to square)"),
                    ),
                    Framing::Pad(_) if n == 0 => (
                        format!("All {total} are already square. Pad would write nothing."),
                        format!("Run (0 of {total} to pad)"),
                    ),
                    Framing::Pad(_) => (
                        format!(
                            "{n} of {total} would be padded to a square and held to {c} px, the least square first \u{b7} {rest} already square, left alone"
                        ),
                        format!("Run ({n} of {total} to pad)"),
                    ),
                    Framing::Convert if n == 0 => (
                        format!("None of the {total} is a PNG. Convert would write nothing."),
                        format!("Run (0 of {total} to convert)"),
                    ),
                    Framing::Convert => (
                        format!(
                            "{n} of {total} are PNGs and would become JPEGs of the same pixels, the largest first \u{b7} {rest} not PNG, left alone"
                        ),
                        format!("Run ({n} of {total} to convert)"),
                    ),
                    Framing::Cap if n == 0 => (
                        format!("All {total} are already within {c} px. Cap would write nothing."),
                        format!("Run (0 of {total} to shrink)"),
                    ),
                    Framing::Cap => (
                        format!(
                            "{n} of {total} would be shrunk to at most {c} px, the largest first \u{b7} {rest} already within it, left alone"
                        ),
                        format!("Run ({n} of {total} to shrink)"),
                    ),
                    _ => (
                        format!("All {total}, in run order, as the run would write them"),
                        format!("Run ({total} file{})", if total == 1 { "" } else { "s" }),
                    ),
                };
                head.set_text(&text);
                b_run.set_label(&run);
                files_head.set_text(&format!(
                    "Files ({n}){}",
                    if recipe.framing.keeps_file() { " \u{b7} the ones that change" } else { "" }
                ));
                let items = plan
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| GridItem::new(i + 1, p, &strip, recipe))
                    .collect();
                show_plan(items, Some(recipe));
                // After a run into the library the recount refreshes the
                // grid behind that run's results; it does not take their place.
                if !hold_results.replace(false) {
                    main_stack.set_visible_child_name("grid");
                }
            }
        ));
        glib::ControlFlow::Continue
    });

    page
}

/// The framing dropdown's entries, in order.
fn framing_at(i: u32) -> Framing {
    match i {
        1 => Framing::Fit,
        2 => Framing::Cap,
        3 => Framing::Square,
        // The fill is chosen beside it; `recipe_now` puts it in.
        4 => Framing::Pad(PadFill::Edge),
        5 => Framing::Convert,
        _ => Framing::Cover,
    }
}

/// The source row's readout for a loaded list: its name and what it holds.
fn list_readout(p: &Path, l: &CoverList) -> String {
    let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut t = format!("{name} \u{b7} {} lines \u{b7} {}", l.lines.len(), l.root.display());
    if !l.skipped.is_empty() {
        t += &format!(" \u{b7} {} unreadable", l.skipped.len());
    }
    t
}

/// Fill the survey readout: what the scope and the filter select. The files
/// themselves are in the numbered list below it.
fn show_survey(s: &Survey, what: &str, needle: &str, lbl: &Label) {
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    lbl.remove_css_class("error");
    if s.total == 0 {
        lbl.add_css_class("error");
        lbl.set_text(&if needle.is_empty() {
            "No images found under that scope.".to_string()
        } else {
            format!("Nothing matches \u{201c}{needle}\u{201d}. Clear the filter to take every image.")
        });
        return;
    }
    let mut t = format!("{} in {}", plural(s.total, "image"), plural(s.groups.len(), what));
    if s.empty_roots > 0 {
        t += &format!(" \u{b7} {} matched nothing", plural(s.empty_roots, what));
    }
    if s.unreadable > 0 {
        t += &format!(" \u{b7} {} could not be read", plural(s.unreadable, what));
    }
    if s.shared_names > 0 {
        t += &format!(
            " \u{b7} {} with two images of one name (e.g. cover.jpg + cover.png): both kept, the extension goes into the output name",
            plural(s.shared_names, what)
        );
    }
    lbl.set_text(&t);
}

/// A thumbnail's bytes as a texture.
fn thumb_texture(t: ThumbBytes) -> gtk::gdk::Texture {
    let (bytes, w, h, rowstride, has_alpha) = t;
    let pb = gdk_pixbuf::Pixbuf::from_bytes(
        &glib::Bytes::from_owned(bytes),
        gdk_pixbuf::Colorspace::Rgb,
        has_alpha,
        8,
        w,
        h,
        rowstride,
    );
    gtk::gdk::Texture::for_pixbuf(&pb)
}

/// Threads rendering grid thumbnails. Each cell is a decode and a render at
/// the full canvas size, so a few in parallel keep up with scrolling.
const RENDER_WORKERS: usize = 4;

/// The PNGs a Convert will refuse, for its confirm. Empty when there are none.
fn refusal_words(t: ConvertTally) -> String {
    let pngs = |n: usize| format!("{n} PNG{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if t.transparent > 0 {
        parts.push(format!("{} with transparent areas", pngs(t.transparent)));
    }
    if t.other > 0 {
        parts.push(format!("{} for another reason (Dry run says which)", pngs(t.other)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("Will be refused and left as they are: {}.", parts.join(", "))
    }
}

/// Where a grid cell asks for its render: (position, file).
/// "0.4.0-beta.2+abc" → "0.4.0": the suite's version chip shows only
/// major.minor.patch.
fn short_version(v: &str) -> &str {
    v.split(['-', '+']).next().unwrap_or(v)
}

/// Batch → Picker: open the grid's files in the editor, starting at one.
/// Filled by the image view once its browse list exists; Batch only calls it.
type OpenInPicker = Rc<RefCell<Option<Rc<dyn Fn(Vec<PathBuf>, usize)>>>>;

/// A callback filled in after the widget that calls it is built.
type FnSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

type RenderTx = Rc<RefCell<Option<async_channel::Sender<(u32, PathBuf)>>>>;

type Shot = std::result::Result<(gtk::gdk::Texture, (i32, i32)), String>;

/// One file in the Batch model: what both views show, and the grid's
/// thumbnails once they have rendered.
struct GridItem {
    /// Its number, the same in the grid and in the Files list.
    n: usize,
    p: Planned,
    /// The path as the survey shows it, relative to the scope.
    rel: String,
    /// What the run does to it, from the header.
    words: String,
    /// The same, short enough for a grid cell: "600×535 → 535×535".
    short: String,
    keeps: bool,
    /// The render generation it belongs to; set by `show_plan`.
    gen: u64,
    asked: Cell<bool>,
    /// Before and after, once rendered.
    shots: RefCell<Option<[Shot; 2]>>,
    /// The grid cell it is bound to, if it is on screen.
    pic: RefCell<Option<glib::WeakRef<gtk::Picture>>>,
    cap: RefCell<Option<glib::WeakRef<Label>>>,
}

impl GridItem {
    fn new(n: usize, p: Planned, strip: &Path, r: Recipe) -> GridItem {
        let words = match p.dims {
            None => "size unreadable".to_string(),
            Some(d) if matches!(r.framing, Framing::Pad(_)) => pad_words(d, out_dims(d, r)),
            Some((w, h)) if r.framing == Framing::Convert => format!("{w} \u{d7} {h} \u{b7} PNG \u{2192} JPEG"),
            Some(d) if r.framing.keeps_file() => change_words(d, out_dims(d, r)),
            Some((w, h)) => {
                let (ow, oh) = out_dims((w, h), r);
                format!("{w} \u{d7} {h} \u{2192} {ow} \u{d7} {oh}")
            }
        };
        let short = match p.dims {
            None => "size unreadable".to_string(),
            Some(d) => short_words(d, out_dims(d, r)),
        };
        GridItem {
            n,
            short,
            rel: p.path.strip_prefix(strip).unwrap_or(&p.path).display().to_string(),
            words,
            keeps: r.framing.keeps_file(),
            p,
            gen: 0,
            asked: Cell::new(false),
            shots: RefCell::new(None),
            pic: RefCell::new(None),
            cap: RefCell::new(None),
        }
    }
}

/// A change in a grid cell's width.
fn short_words(from: (i32, i32), to: (i32, i32)) -> String {
    format!("{}\u{d7}{} \u{2192} {}\u{d7}{}", from.0, from.1, to.0, to.1)
}

/// Show an item's thumbnail and words in the grid cell it is bound to, if
/// any. Before it has rendered, the cell keeps its size and shows the words.
fn paint_cell(it: &GridItem, before: bool) {
    let pic = it.pic.borrow().as_ref().and_then(|w| w.upgrade());
    let cap = it.cap.borrow().as_ref().and_then(|w| w.upgrade());
    let (Some(pic), Some(cap)) = (pic, cap) else { return };
    let shots = it.shots.borrow();
    let mut words = it.words.clone();
    let mut short = it.short.clone();
    let mut err = None;
    let mut paint = None;
    if let Some([b, a]) = shots.as_ref() {
        if let (true, Ok((_, from)), Ok((_, to))) = (it.keeps, b, a) {
            // The rendered sizes: these follow an EXIF turn, the header's do not.
            words = change_words(*from, *to);
            short = short_words(*from, *to);
        }
        err = a.as_ref().err().or(b.as_ref().err()).cloned();
        paint = (if before { b } else { a }).as_ref().ok().map(|(t, _)| t.clone());
    }
    pic.set_paintable(paint.as_ref());
    if err.is_some() {
        cap.set_text("would fail");
        cap.add_css_class("error");
    } else {
        cap.set_text(&short);
        cap.remove_css_class("error");
    }
    cap.set_tooltip_text(Some(&match &err {
        Some(e) => format!("{}\n\n{e}", it.p.path.display()),
        None => format!("{}\n{words}", it.p.path.display()),
    }));
}

/// The numbered Files list: number, release, then the path and the change.
fn files_factory() -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, li| {
        let li = li.downcast_ref::<gtk::ListItem>().unwrap();
        let row = GBox::new(Orientation::Horizontal, 10);
        row.set_margin_top(3);
        row.set_margin_bottom(3);
        row.set_margin_start(4);
        row.set_margin_end(6);
        let num = Label::new(None);
        num.add_css_class("dim-label");
        num.add_css_class("numeric");
        num.set_xalign(1.0);
        num.set_width_chars(4);
        num.set_valign(gtk::Align::Start);
        row.append(&num);
        let text = GBox::new(Orientation::Vertical, 0);
        text.set_hexpand(true);
        let name = Label::new(None);
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&name);
        let detail = Label::new(None);
        detail.add_css_class("dim-label");
        detail.add_css_class("caption");
        detail.set_xalign(0.0);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&detail);
        row.append(&text);
        li.set_child(Some(&row));
    });
    f.connect_bind(|_, li| {
        let li = li.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(obj) = li.item().and_downcast::<glib::BoxedAnyObject>() else { return };
        let it = obj.borrow::<GridItem>();
        let Some(row) = li.child().and_downcast::<GBox>() else { return };
        let num = row.first_child().and_downcast::<Label>().unwrap();
        let text = num.next_sibling().unwrap();
        let name = text.first_child().and_downcast::<Label>().unwrap();
        let detail = name.next_sibling().and_downcast::<Label>().unwrap();
        num.set_text(&it.n.to_string());
        name.set_text(&it.p.name);
        let file = it.p.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        detail.set_text(&format!("{} \u{b7} {file}", it.words));
        row.set_tooltip_text(Some(&format!("{}\n{}", it.rel, it.words)));
    });
    f
}

/// The grid: each cell its thumbnail, number and release, and the change.
/// A cell asks for its render when it is first bound, so only the files you
/// scroll to are decoded.
fn grid_factory(
    before: Rc<Cell<bool>>,
    render_gen: Arc<std::sync::atomic::AtomicU64>,
    render_tx: RenderTx,
) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, li| {
        let li = li.downcast_ref::<gtk::ListItem>().unwrap();
        let cell = GBox::new(Orientation::Vertical, 2);
        cell.set_margin_top(4);
        cell.set_margin_bottom(4);
        cell.set_margin_start(4);
        cell.set_margin_end(4);
        let pic = gtk::Picture::new();
        pic.set_size_request(GRID_PX, GRID_PX);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.add_css_class("frame");
        cell.append(&pic);
        let title = Label::new(None);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_max_width_chars(20);
        title.add_css_class("caption");
        cell.append(&title);
        let cap = Label::new(None);
        cap.set_ellipsize(gtk::pango::EllipsizeMode::End);
        cap.set_max_width_chars(24);
        cap.add_css_class("dim-label");
        cap.add_css_class("caption");
        cell.append(&cap);
        li.set_child(Some(&cell));
    });
    f.connect_bind(move |_, li| {
        let li = li.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(obj) = li.item().and_downcast::<glib::BoxedAnyObject>() else { return };
        let it = obj.borrow::<GridItem>();
        let Some(cell) = li.child().and_downcast::<GBox>() else { return };
        let pic = cell.first_child().and_downcast::<gtk::Picture>().unwrap();
        let title = pic.next_sibling().and_downcast::<Label>().unwrap();
        let cap = title.next_sibling().and_downcast::<Label>().unwrap();
        title.set_text(&format!("{}  \u{b7}  {}", it.n, it.p.name));
        title.set_tooltip_text(Some(&it.p.name));
        *it.pic.borrow_mut() = Some(pic.downgrade());
        *it.cap.borrow_mut() = Some(cap.downgrade());
        if it.shots.borrow().is_none() && !it.asked.get() && it.gen == render_gen.load(Ordering::Relaxed) {
            if let Some(tx) = render_tx.borrow().as_ref() {
                it.asked.set(tx.try_send((li.position(), it.p.path.clone())).is_ok());
            }
        }
        paint_cell(&it, before.get());
    });
    f.connect_unbind(|_, li| {
        let li = li.downcast_ref::<gtk::ListItem>().unwrap();
        if let Some(obj) = li.item().and_downcast::<glib::BoxedAnyObject>() {
            let it = obj.borrow::<GridItem>();
            *it.pic.borrow_mut() = None;
            *it.cap.borrow_mut() = None;
        }
    });
    f
}

/// Which of the two the big canvas is showing. The right rail flips between the
/// raw Source and the built Result so you can compare what you loaded against
/// what you have made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Source,
    Result,
}

/// Side of a rail thumbnail, px.
const THUMB: i32 = 140;

/// What the image view hands back to the window: the editor itself, the Batch
/// page (built here because it shares the canvas size), and the right rail's
/// revealer, which the header's toggle drives.
struct ImageView {
    editor: GBox,
    batch: GBox,
    rail: gtk::Revealer,
    /// Switches the window to the Picker page; the window fills it in.
    to_picker: FnSlot,
}

fn build_image_view(window: &ApplicationWindow, shared: &SharedState) -> ImageView {
    // The document: the loaded source, where it sits, and every build step on
    // it (see composition.rs). None until something is opened. It changes
    // ONLY through `mutate`, below.
    let doc: Rc<RefCell<Option<Composition>>> = Rc::new(RefCell::new(None));
    // `render_raster(doc)` while the document has build steps, else None. A
    // cache of the document, written only by `mutate` — never state of its
    // own. The area draws it in preference to the live-placed source, so the
    // disc IS the preview: you are looking at the thing you would save.
    let result: Rc<RefCell<Option<gdk_pixbuf::Pixbuf>>> = Rc::new(RefCell::new(None));
    let name: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    // Set only for SVG. Its presence is what makes the file's DECLARED colours
    // available instead of quantised pixels.
    let svg: Rc<RefCell<Option<SvgInfo>>> = Rc::new(RefCell::new(None));
    let grid_on: Rc<RefCell<bool>> = Rc::new(RefCell::new(true));
    // The output size, live. Everything that draws or exports reads it here
    // rather than from a constant.
    let canvas: Rc<Cell<i32>> = Rc::new(Cell::new(sane_canvas(shared.borrow().data.canvas)));
    // Which guides fired on the last move — drawn so you can SEE why the image
    // stopped. A snap you cannot see is just a bug.
    let snapped: Rc<RefCell<(bool, bool)>> = Rc::new(RefCell::new((false, false)));
    // Which the big canvas is showing. Result by default — with no build applied
    // the result IS the framed source, so it starts honest.
    let view: Rc<Cell<ViewMode>> = Rc::new(Cell::new(ViewMode::Result));
    // The path the current image came from — the target for Overwrite. None for a
    // Blank canvas (nothing to overwrite) or before anything is loaded.
    let src_path: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    // Pointer position over the canvas (widget coords), or None when it has left.
    // Drives the crosshair guides + the position/colour readout.
    let hover: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));

    let box_ = GBox::new(Orientation::Vertical, 8);

    let header = GBox::new(Orientation::Horizontal, 8);
    let title = Label::new(Some("Image"));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    header.append(&title);

    let file_lbl = Label::new(Some("no image"));
    file_lbl.add_css_class("dim-label");
    file_lbl.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file_lbl.set_max_width_chars(28);
    header.append(&file_lbl);

    // Undo / redo. Bound to the window actions (defined with the history,
    // below), so they grey out exactly when Ctrl+Z would do nothing.
    let undo_box = GBox::new(Orientation::Horizontal, 0);
    undo_box.add_css_class("linked");
    for (icon, action, tip) in [
        ("edit-undo-symbolic", "win.undo", "Undo (Ctrl+Z)"),
        ("edit-redo-symbolic", "win.redo", "Redo (Ctrl+Shift+Z)"),
    ] {
        let b = Button::from_icon_name(icon);
        b.set_action_name(Some(action));
        b.set_tooltip_text(Some(tip));
        undo_box.append(&b);
    }
    header.append(&undo_box);

    let open_btn = Button::with_label("Open");
    open_btn.set_tooltip_text(Some("Open an image (PNG / SVG / JPEG / WebP)"));
    header.append(&open_btn);

    // Blank is a choice of ground: White (as it always was) or Clear, a
    // transparent canvas, where + Background fills behind everything at once
    // and a saved PNG keeps the transparency. A menu, so the header does not
    // grow a button.
    let blank_btn = gtk::MenuButton::new();
    blank_btn.set_label("Blank");
    blank_btn.set_tooltip_text(Some(
        "Start from nothing: a White canvas, or a Clear (transparent) one — build a label from squares, type and masks",
    ));
    let blank_pop = gtk::Popover::new();
    let blank_box = GBox::new(Orientation::Vertical, 2);
    let blank_white = Button::with_label("White");
    blank_white.set_tooltip_text(Some("A white canvas. Invert gives a black ground."));
    let blank_clear = Button::with_label("Clear");
    blank_clear.set_tooltip_text(Some(
        "A transparent canvas: only what you build is in the file. + Background fills behind it all, and Save PNG keeps the transparency.",
    ));
    for b in [&blank_white, &blank_clear] {
        b.add_css_class("flat");
        b.child().and_downcast::<Label>().map(|l| l.set_xalign(0.0));
        blank_box.append(b);
    }
    blank_pop.set_child(Some(&blank_box));
    blank_btn.set_popover(Some(&blank_pop));
    header.append(&blank_btn);

    let browse_btn = Button::with_label("Browse…");
    browse_btn.set_tooltip_text(Some(
        "Open a FOLDER and scroll through every image in it (◀ ▶ or the arrow keys) — a cover directory, a release collection.",
    ));
    header.append(&browse_btn);

    let pal_btn = Button::with_label("Palette from image");
    pal_btn.set_tooltip_text(Some(
        "Extract the image's dominant colours as a new palette",
    ));
    pal_btn.set_sensitive(false);
    header.append(&pal_btn);
    box_.append(&header);

    // ---- placement controls -----------------------------------------------
    let ctl = GBox::new(Orientation::Horizontal, 6);
    let sizes: Vec<String> = CANVAS_SIZES.iter().map(|n| format!("{n}×{n}")).collect();
    let size_dd = gtk::DropDown::from_strings(&sizes.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    size_dd.set_selected(
        CANVAS_SIZES
            .iter()
            .position(|n| *n == canvas.get())
            .unwrap_or(1) as u32,
    );
    size_dd.set_tooltip_text(Some(
        "Output size. Changing it keeps your framing — the square around the picture grows, the picture does not move.",
    ));
    ctl.append(&size_dd);

    let b_grid = ToggleButton::with_label("Grid");
    b_grid.set_active(true);
    b_grid.set_tooltip_text(Some("Thirds + centre cross. A guide — never exported."));
    ctl.append(&b_grid);

    // What the transparent parts are seen against. A viewing condition, the
    // same category as the grid: it is drawn by the canvas and must never
    // reach `render_raster`, or Save would write it into the file.
    let backdrop: Rc<Cell<Backdrop>> = Rc::new(Cell::new(Backdrop::Checker));
    let backdrop_dd = gtk::DropDown::from_strings(&["Checker", "Grey", "Black", "White", "Colour"]);
    backdrop_dd.set_tooltip_text(Some(
        "Preview background, so transparency can be judged against what the artwork will sit on. Never written to the file. Colour = the current colour, taken when you choose it.",
    ));
    ctl.append(&backdrop_dd);

    let b_fit = Button::with_label("Fit");
    b_fit.set_tooltip_text(Some("Whole image inside the canvas"));
    let b_cover = Button::with_label("Cover");
    b_cover.set_tooltip_text(Some("Fill the canvas — no gaps"));
    let b_centre = Button::with_label("Centre");
    b_centre.set_tooltip_text(Some("Centre without changing the zoom"));
    let b_11 = Button::with_label("1:1");
    b_11.set_tooltip_text(Some("Actual pixels"));
    // Fit, smaller: the whole image at 75% or 50% of the canvas, centred,
    // with a margin round it — then + Background fills the margin.
    let b_75 = Button::with_label("75%");
    b_75.set_tooltip_text(Some("Fit at 75%: the whole image, three quarters of the canvas, centred"));
    let b_50 = Button::with_label("50%");
    b_50.set_tooltip_text(Some("Fit at 50%: the whole image, half the canvas, centred"));
    for b in [&b_fit, &b_75, &b_50, &b_cover, &b_centre, &b_11] {
        b.set_sensitive(false);
        ctl.append(b);
    }
    b_grid.set_sensitive(false);
    ctl.set_visible(false);
    box_.append(&ctl);

    // ---- browse nav: only shown while scrolling a folder --------------------
    let nav = GBox::new(Orientation::Horizontal, 6);
    let b_prev = Button::from_icon_name("go-previous-symbolic");
    b_prev.set_tooltip_text(Some("Previous image (←)"));
    let b_next = Button::from_icon_name("go-next-symbolic");
    b_next.set_tooltip_text(Some("Next image (→)"));
    let nav_lbl = Label::new(None);
    nav_lbl.add_css_class("dim-label");
    nav_lbl.set_hexpand(true);
    nav_lbl.set_xalign(0.0);
    nav_lbl.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    nav.append(&b_prev);
    nav.append(&b_next);
    nav.append(&nav_lbl);
    nav.set_visible(false);
    box_.append(&nav);

    // The browse list and where we are in it. A plain Vec of paths so the SAME
    // nav can later be fed by the published manifest's covers, not only a folder.
    let browse: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let browse_idx: Rc<Cell<usize>> = Rc::new(Cell::new(0));

    // 400x400 is the floor, not the size — it expands with the window.
    // The two rail thumbnails, created before the draw func so the canvas can
    // ask them to redraw whenever it does — which means every state change
    // reaches them for free, with no plumbing through each handler.
    let src_thumb = gtk::DrawingArea::new();
    let res_thumb = gtk::DrawingArea::new();
    for t in [&src_thumb, &res_thumb] {
        t.set_content_width(THUMB);
        t.set_content_height(THUMB);
        t.add_css_class("frame");
    }

    let area = gtk::DrawingArea::new();
    area.set_content_width(400);
    area.set_content_height(400);
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.add_css_class("frame");

    // Created here, laid out in the Disc row below: `mutate` keeps them honest.
    let b_save = Button::with_label("Save PNG…");
    b_save.set_sensitive(false);
    // Save as SVG: on only when every step has a vector form; when off, the
    // tooltip says which step stops it.
    let b_save_svg = Button::with_label("Save SVG…");
    b_save_svg.set_sensitive(false);
    // Template: the source is placed but not drawn, a faint guide to trace
    // over. It never reaches the file, so a bitmap template does not stop SVG.
    let b_template = ToggleButton::with_label("Template");
    b_template.set_tooltip_text(Some(
        "Use the image as a guide only: placed and shown faintly, never written. Build over it (squares, a Blank-style design) and save as SVG even when the image is a PNG or JPEG.",
    ));
    b_template.set_sensitive(false);
    ctl.append(&b_template);
    // Overwrite writes the result back over the ORIGINAL file, in its own
    // format — only offered for a PNG or JPEG source (`src_can_overwrite`).
    let b_overwrite = Button::with_label("Overwrite");
    b_overwrite.add_css_class("destructive-action");
    b_overwrite.set_sensitive(false);

    // Undo / redo. Window actions, so the header buttons and Ctrl+Z share one
    // enabled state that cannot disagree with itself.
    let history: Rc<RefCell<History>> = Rc::new(RefCell::new(History::default()));
    let act_undo = gio::SimpleAction::new("undo", None);
    let act_redo = gio::SimpleAction::new("redo", None);
    act_undo.set_enabled(false);
    act_redo.set_enabled(false);
    window.add_action(&act_undo);
    window.add_action(&act_redo);
    // The keys are a BUBBLE-phase controller on the window, not application
    // accels. `set_accels_for_action` fires before the focused widget sees
    // the key, so Ctrl+Z typed into the batch filter undid a canvas step
    // instead of the typing. Bubbling lets a text field handle its own undo
    // first; only a key nothing below wanted reaches the document.
    let keys = gtk::ShortcutController::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
    for (trigger, action) in [
        ("<Control>z", "win.undo"),
        ("<Control><Shift>z", "win.redo"),
        ("<Control>y", "win.redo"),
    ] {
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::NamedAction::new(action)),
        ));
    }
    window.add_controller(keys);
    let sync_history: Rc<dyn Fn()> = {
        let history = history.clone();
        let act_undo = act_undo.clone();
        let act_redo = act_redo.clone();
        Rc::new(move || {
            let h = history.borrow();
            act_undo.set_enabled(h.can_undo());
            act_redo.set_enabled(h.can_redo());
        })
    };

    // Told about every document put on screen (edit, undo, redo, a new file),
    // after it is THE document. The Type controls fill it, so they follow undo.
    let doc_shown: Rc<RefCell<Option<Rc<dyn Fn(&Composition)>>>> = Rc::new(RefCell::new(None));

    // Put a document on screen: render it, and only if that succeeds make it
    // THE document. Records nothing — `mutate` is the edit path, and undo /
    // redo / opening a file call this directly.
    let show_doc: Rc<dyn Fn(Composition) -> bool> = {
        let doc = doc.clone();
        let result = result.clone();
        let view = view.clone();
        let area = area.clone();
        let window = window.clone();
        let src_path = src_path.clone();
        let b_save = b_save.clone();
        let b_save_svg = b_save_svg.clone();
        let b_template = b_template.clone();
        let b_overwrite = b_overwrite.clone();
        let canvas = canvas.clone();
        let size_dd = size_dd.clone();
        let shared = shared.clone();
        let doc_shown = doc_shown.clone();
        Rc::new(move |next: Composition| {
            let built = next.has_build();
            match next.vector_refusal() {
                None => {
                    b_save_svg.set_sensitive(true);
                    b_save_svg.set_tooltip_text(Some("Write the composition as SVG: the source and every step as vectors"));
                }
                Some(why) => {
                    b_save_svg.set_sensitive(false);
                    b_save_svg.set_tooltip_text(Some(&format!("No SVG: {why}")));
                }
            }
            // The toggle follows the document, so undo puts it back too.
            b_template.set_sensitive(true);
            if b_template.is_active() != next.is_template() {
                b_template.set_active(next.is_template());
            }
            let rendered = if built {
                match render_raster(&next) {
                    Ok(pb) => Some(pb),
                    Err(e) => {
                        let step = next.ops.last().map_or("Build".to_string(), |op| op.label());
                        show_error(&window, &format!("{step} failed: {e}"));
                        return false;
                    }
                }
            } else {
                None
            };
            // The size picker follows the document, so undoing a size change
            // puts the picker back too. `canvas` is set FIRST: the picker's
            // handler then sees no change and does not edit again.
            if next.canvas != canvas.get() {
                canvas.set(next.canvas);
                if let Some(i) = CANVAS_SIZES.iter().position(|n| *n == next.canvas) {
                    size_dd.set_selected(i as u32);
                }
                let mut s = shared.borrow_mut();
                s.data.canvas = next.canvas;
                let _ = save_data(&s.data);
            }
            let shown = next.clone();
            *doc.borrow_mut() = Some(next);
            *result.borrow_mut() = rendered;
            let hook = doc_shown.borrow().clone();
            if let Some(hook) = hook {
                hook(&shown);
            }
            // Framing alone is worth writing (a cover squared by hand), so
            // both are on whenever there is a document, built or not.
            b_save.set_sensitive(true);
            b_overwrite.set_sensitive(src_can_overwrite(&src_path.borrow()));
            if built {
                // You just built something — show it. Editing while looking at
                // the raw source would be invisible.
                view.set(ViewMode::Result);
            }
            area.queue_draw();
            true
        })
    };

    // The ONE way the document is edited. Callers clone the current value,
    // edit the copy, and hand it here with the gesture it belongs to ("drag",
    // "zoom") or None for a discrete edit. Anything that writes `doc` without
    // coming through here is a bug: the preview would not follow it, and it
    // would not be undoable.
    let mutate: Rc<dyn Fn(Composition, Option<&'static str>)> = {
        let doc = doc.clone();
        let history = history.clone();
        let show_doc = show_doc.clone();
        let sync_history = sync_history.clone();
        Rc::new(move |next: Composition, group: Option<&'static str>| {
            let prev = doc.borrow().clone();
            if prev.as_ref() == Some(&next) {
                return; // Centre when already centred is not a step
            }
            if show_doc(next) {
                if let Some(p) = prev {
                    history.borrow_mut().record(p, group, std::time::Instant::now());
                }
                sync_history();
            }
        })
    };

    // Undo and redo swap documents; a failed render (which should not happen,
    // since each of these rendered once already) leaves the stacks as they were.
    for (act, back) in [(&act_undo, true), (&act_redo, false)] {
        act.connect_activate(clone!(
            #[strong]
            doc,
            #[strong]
            history,
            #[strong]
            show_doc,
            #[strong]
            sync_history,
            move |_, _| {
                let Some(cur) = doc.borrow().clone() else { return };
                let step = {
                    let mut h = history.borrow_mut();
                    if back { h.undo(cur.clone()) } else { h.redo(cur.clone()) }
                };
                if let Some(target) = step {
                    if !show_doc(target.clone()) {
                        let mut h = history.borrow_mut();
                        let _ = if back { h.redo(target) } else { h.undo(target) };
                    }
                }
                sync_history();
            }
        ));
    }

    area.set_draw_func(clone!(
        #[strong]
        canvas,
        #[strong]
        doc,
        #[strong]
        result,
        #[strong]
        grid_on,
        #[strong]
        snapped,
        #[strong]
        view,
        #[strong]
        hover,
        #[strong]
        backdrop,
        #[weak]
        src_thumb,
        #[weak]
        res_thumb,
        move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            // The canvas is the source of truth for what is on screen; whenever it
            // repaints, nudge the thumbnails to repaint too. Queuing from inside a
            // draw just marks the next frame — it does not recurse.
            src_thumb.queue_draw();
            res_thumb.queue_draw();

            // Read the ViewMode and pointer NOW: `view` gets shadowed further down
            // by the fitted() scale factor, so grab what we need up front.
            let vmode = view.get();
            let hov = hover.get();

            // Checkerboard: what is transparent must LOOK transparent, or a
            // white logo on nothing reads as a white logo on white.
            let sq = 12.0;
            cr.set_source_rgb(0.16, 0.16, 0.17);
            let _ = cr.paint();
            cr.set_source_rgb(0.21, 0.21, 0.22);
            let mut y = 0.0;
            let mut row = 0;
            while y < h {
                let mut x = if row % 2 == 0 { 0.0 } else { sq };
                while x < w {
                    cr.rectangle(x, y, sq, sq);
                    x += sq * 2.0;
                }
                y += sq;
                row += 1;
            }
            let _ = cr.fill();

            // Source view: the raw file, fit into the widget at its own aspect —
            // no canvas, no grid. A plain look at what you loaded.
            let src = doc_src(&doc.borrow());
            let place = doc_place(&doc.borrow());
            let ghost = doc.borrow().as_ref().is_some_and(|d| d.is_template());
            if vmode == ViewMode::Source {
                if let Some(pb) = src.clone() {
                    let (ox, oy, sc) = fitted(pb.width() as f64, pb.height() as f64, w, h);
                    cr.save().ok();
                    cr.translate(ox, oy);
                    cr.scale(sc, sc);
                    paint_backdrop(cr, backdrop.get(), 0.0, 0.0, pb.width() as f64, pb.height() as f64);
                    cr.set_source_pixbuf(&pb, 0.0, 0.0);
                    if sc > 1.0 {
                        cr.source().set_filter(gtk::cairo::Filter::Nearest);
                    }
                    let _ = cr.paint();
                    cr.restore().ok();
                }
                // Crosshair over the source view too.
                if let Some((px, py)) = hov {
                    let info = pixel_under(
                        px, py, w, h, vmode, canvas.get(),
                        &result.borrow(), &src, place,
                    );
                    draw_crosshair(cr, w, h, px, py, info);
                }
                return;
            }

            // The CANVAS is what is fitted into the widget — not the image. The
            // image lives on the canvas, and may hang off its edges.
            let cv = canvas.get();
            let (ox, oy, view) = fitted(cv as f64, cv as f64, w, h);
            cr.save().ok();
            cr.translate(ox, oy);
            cr.scale(view, view);

            // Everything is clipped to the canvas: what falls outside the 400x400
            // is not in the output, so it must not be in the preview either.
            cr.rectangle(0.0, 0.0, cv as f64, cv as f64);
            cr.clip();
            paint_backdrop(cr, backdrop.get(), 0.0, 0.0, cv as f64, cv as f64);

            if let Some(pb) = result.borrow().clone() {
                // Build steps applied: their render IS the result, drawn as-is.
                cr.set_source_pixbuf(&pb, 0.0, 0.0);
                if view > 1.0 {
                    cr.source().set_filter(gtk::cairo::Filter::Nearest);
                }
                let _ = cr.paint();
            }
            // The placed source: drawn as the picture when nothing is built,
            // and as a faint ghost over everything when it is a Template.
            if let Some(pb) = src.filter(|_| ghost || result.borrow().is_none()) {
                let p = place;
                cr.save().ok();
                cr.translate(p.dx, p.dy);
                cr.scale(p.scale, p.scale);
                cr.set_source_pixbuf(&pb, 0.0, 0.0);
                // Nearest when magnified: a colour tool must not invent colours.
                if p.scale * view > 1.0 {
                    cr.source().set_filter(gtk::cairo::Filter::Nearest);
                }
                let _ = if ghost { cr.paint_with_alpha(0.3) } else { cr.paint() };
                cr.restore().ok();
            }

            // Grid — thirds, plus an emphasised centre cross. Drawn OVER the
            // image (it is a guide, not part of the picture) and never exported.
            if *grid_on.borrow() && result.borrow().is_none() {
                let c = cv as f64;
                cr.set_line_width(1.0 / view);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.18);
                for i in 1..3 {
                    let t = c * i as f64 / 3.0;
                    cr.move_to(t, 0.0);
                    cr.line_to(t, c);
                    cr.move_to(0.0, t);
                    cr.line_to(c, t);
                }
                let _ = cr.stroke();
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
                cr.move_to(c / 2.0, 0.0);
                cr.line_to(c / 2.0, c);
                cr.move_to(0.0, c / 2.0);
                cr.line_to(c, c / 2.0);
                let _ = cr.stroke();
            }

            // Snap guides — cyan, only while a guide is actually holding.
            let (sx, sy) = *snapped.borrow();
            if (sx || sy) && result.borrow().is_none() {
                let c = cv as f64;
                cr.set_source_rgba(0.2, 0.9, 1.0, 0.9);
                cr.set_line_width(1.5 / view);
                if sx {
                    cr.move_to(c / 2.0, 0.0);
                    cr.line_to(c / 2.0, c);
                }
                if sy {
                    cr.move_to(0.0, c / 2.0);
                    cr.line_to(c, c / 2.0);
                }
                let _ = cr.stroke();
            }

            cr.restore().ok();

            // Canvas border — the 400x400 bound, so you can see what you are
            // composing INTO.
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
            cr.set_line_width(1.0);
            cr.rectangle(ox + 0.5, oy + 0.5, cv as f64 * view - 1.0, cv as f64 * view - 1.0);
            let _ = cr.stroke();

            // Crosshair on top of everything — guides + coordinate/colour readout.
            if let Some((px, py)) = hov {
                let info = pixel_under(
                    px, py, w, h, vmode, cv,
                    &result.borrow(), &doc_src(&doc.borrow()), place,
                );
                draw_crosshair(cr, w, h, px, py, info);
            }
        }
    ));

    // A crosshair cursor over the canvas — this is a place for precise work, and
    // an arrow does not say that.
    area.set_cursor_from_name(Some("crosshair"));

    // Track the pointer for the crosshair guides + readout.
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion(clone!(
        #[strong]
        hover,
        #[weak]
        area,
        move |_, x, y| {
            hover.set(Some((x, y)));
            area.queue_draw();
        }
    ));
    motion.connect_leave(clone!(
        #[strong]
        hover,
        #[weak]
        area,
        move |_| {
            hover.set(None);
            area.queue_draw();
        }
    ));
    area.add_controller(motion);

    // Click a pixel -> it becomes the current colour, exactly as a screen pick
    // does, so it flows into the history and the palettes. Uses the SAME mapping
    // as the hover readout, so what the crosshair shows is what a click picks.
    let click = gtk::GestureClick::new();
    click.connect_pressed(clone!(
        #[strong]
        doc,
        #[strong]
        result,
        #[strong]
        canvas,
        #[strong]
        view,
        #[strong]
        shared,
        #[weak]
        window,
        #[weak]
        area,
        move |_, _, px, py| {
            let (w, h) = (area.width() as f64, area.height() as f64);
            let Some((_, _, c)) = pixel_under(
                px, py, w, h, view.get(), canvas.get(),
                &result.borrow(), &doc_src(&doc.borrow()), doc_place(&doc.borrow()),
            ) else {
                return; // clicked the checkerboard / outside the canvas
            };
            {
                let mut s = shared.borrow_mut();
                s.current = Some(c);
                // Identical to the screen picker's path — a pick is a pick.
                s.data.history.retain(|x| *x != c);
                s.data.history.insert(0, c);
                s.data.history.truncate(HISTORY_LIMIT);
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_swatch(&s);
            refresh_code(&s);
            refresh_history_ui(&s, &window, &shared);
            copy_to_clipboard(&window, &c.format(s.data.format));
        }
    ));
    area.add_controller(click);

    // Drag to reposition. The click gesture above still picks — GTK routes a
    // press to both, and a drag that never moves is just a click.
    let drag = gtk::GestureDrag::new();
    let start: Rc<RefCell<Placement>> = Rc::new(RefCell::new(Placement {
        dx: 0.0,
        dy: 0.0,
        scale: 1.0,
    }));
    drag.connect_drag_begin(clone!(
        #[strong]
        doc,
        #[strong]
        start,
        #[strong]
        history,
        move |_, _, _| {
            *start.borrow_mut() = doc_place(&doc.borrow());
            // A new drag is a new undo step, even straight after another.
            history.borrow_mut().break_group();
        }
    ));
    drag.connect_drag_update(clone!(
        #[strong]
        canvas,
        #[strong]
        doc,
        #[strong]
        mutate,
        #[strong]
        start,
        #[strong]
        snapped,
        #[strong]
        view,
        #[weak]
        area,
        move |_, ox, oy| {
            let Some(mut d) = doc.borrow().clone() else { return };
            if d.has_build() {
                return; // build steps applied — reset to move it again
            }
            // Framing is a Result-view act; if you were eyeing the Source, drag
            // snaps you back to what you are actually changing.
            view.set(ViewMode::Result);
            let src = d.source.raster.clone();
            // Widget pixels -> canvas pixels. Without dividing by the view scale
            // the image would race ahead of (or lag) the cursor.
            let cv = canvas.get();
            let (_, _, view) = fitted(
                cv as f64,
                cv as f64,
                area.width() as f64,
                area.height() as f64,
            );
            let s0 = *start.borrow();
            let want = Placement {
                dx: s0.dx + ox / view,
                dy: s0.dy + oy / view,
                scale: s0.scale,
            };
            let (p, sx, sy) = snap(want, src.width(), src.height(), cv);
            *snapped.borrow_mut() = (sx, sy);
            d.set_placement(p);
            mutate(d, Some("drag"));
        }
    ));
    drag.connect_drag_end(clone!(
        #[strong]
        snapped,
        #[weak]
        area,
        move |_, _, _| {
            *snapped.borrow_mut() = (false, false);
            area.queue_draw();
        }
    ));
    area.add_controller(drag);

    // Scroll to zoom, about the canvas centre.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    scroll.connect_scroll(clone!(
        #[strong]
        canvas,
        #[strong]
        doc,
        #[strong]
        mutate,
        #[strong]
        view,
        move |_, _, dy| {
            let Some(mut d) = doc.borrow().clone() else {
                return glib::Propagation::Proceed;
            };
            if d.has_build() {
                return glib::Propagation::Proceed;
            }
            view.set(ViewMode::Result);
            let mut p = d.placement();
            let c = canvas.get() as f64 / 2.0;
            // Keep the canvas centre fixed under the zoom, so the thing you are
            // looking at does not fly off.
            let old = p.scale;
            let new = (old * if dy < 0.0 { 1.1 } else { 1.0 / 1.1 }).clamp(0.02, 20.0);
            p.dx = c - (c - p.dx) * (new / old);
            p.dy = c - (c - p.dy) * (new / old);
            p.scale = new;
            d.set_placement(p);
            mutate(d, Some("zoom"));
            glib::Propagation::Stop
        }
    ));
    area.add_controller(scroll);

    // "Colour" takes the current colour when it is chosen, and keeps it: a
    // backdrop that changed under you every time you picked would be a
    // backdrop you could not compare against. Choose Colour again to update.
    backdrop_dd.connect_selected_notify(clone!(
        #[strong]
        backdrop,
        #[strong]
        shared,
        #[weak]
        window,
        #[weak]
        area,
        move |dd| {
            let b = match dd.selected() {
                1 => Backdrop::Grey,
                2 => Backdrop::Black,
                3 => Backdrop::White,
                4 => {
                    let cur = {
                        let s = shared.borrow();
                        s.current.or_else(|| s.data.history.first().copied())
                    };
                    match cur {
                        Some(c) => Backdrop::Colour(c),
                        None => {
                            show_error(&window, "Pick a colour first — that is the backdrop.");
                            dd.set_selected(0);
                            return;
                        }
                    }
                }
                _ => Backdrop::Checker,
            };
            backdrop.set(b);
            area.queue_draw(); // cascades to the Result thumbnail
        }
    ));

    b_grid.connect_toggled(clone!(
        #[strong]
        grid_on,
        #[weak]
        area,
        move |b| {
            *grid_on.borrow_mut() = b.is_active();
            area.queue_draw();
        }
    ));

    // Fit / Cover / Centre / 1:1 — the four framings you actually reach for.
    let reframe = {
        let doc = doc.clone();
        let mutate = mutate.clone();
        let canvas = canvas.clone();
        let view = view.clone();
        Rc::new(move |mode: u8| {
            let Some(mut d) = doc.borrow().clone() else { return };
            if d.has_build() {
                return;
            }
            view.set(ViewMode::Result);
            let (sw, sh) = (d.source.raster.width(), d.source.raster.height());
            let cv = canvas.get();
            let c = cv as f64;
            let mut p = d.placement();
            match mode {
                0 => p = Placement::fit(sw, sh, cv),
                4 => p = Placement::fit_at(sw, sh, cv, 0.75),
                5 => p = Placement::fit_at(sw, sh, cv, 0.5),
                1 => p = Placement::cover(sw, sh, cv),
                2 => {
                    // Centre, keeping the current zoom.
                    p.dx = (c - p.w(sw)) / 2.0;
                    p.dy = (c - p.h(sh)) / 2.0;
                }
                _ => {
                    p = Placement {
                        scale: 1.0,
                        dx: (c - sw as f64) / 2.0,
                        dy: (c - sh as f64) / 2.0,
                    };
                }
            }
            d.set_placement(p);
            mutate(d, None);
        })
    };
    for (b, mode) in [(&b_fit, 0u8), (&b_75, 4), (&b_50, 5), (&b_cover, 1), (&b_centre, 2), (&b_11, 3)] {
        let reframe = reframe.clone();
        b.connect_clicked(move |_| reframe(mode));
    }

    box_.append(&area);

    // --- rail thumbnails: draw + click-to-select ---------------------------
    // Source thumb: the raw file, fit into the square.
    src_thumb.set_draw_func(clone!(
        #[strong]
        doc,
        #[strong]
        view,
        move |_, cr, w, h| {
            thumb_checker(cr, w, h);
            if let Some(pb) = doc_src(&doc.borrow()) {
                let (ox, oy, sc) = fitted(pb.width() as f64, pb.height() as f64, w as f64, h as f64);
                cr.save().ok();
                cr.translate(ox, oy);
                cr.scale(sc, sc);
                cr.set_source_pixbuf(&pb, 0.0, 0.0);
                let _ = cr.paint();
                cr.restore().ok();
            }
            thumb_border(cr, w, h, view.get() == ViewMode::Source);
        }
    ));
    // Result thumb: the composite, drawn the same way the canvas draws it —
    // the applied out, or the framed source — fit into the square.
    res_thumb.set_draw_func(clone!(
        #[strong]
        canvas,
        #[strong]
        doc,
        #[strong]
        result,
        #[strong]
        view,
        #[strong]
        backdrop,
        move |_, cr, w, h| {
            thumb_checker(cr, w, h);
            let cv = canvas.get();
            let (ox, oy, sc) = fitted(cv as f64, cv as f64, w as f64, h as f64);
            cr.save().ok();
            cr.translate(ox, oy);
            cr.scale(sc, sc);
            cr.rectangle(0.0, 0.0, cv as f64, cv as f64);
            cr.clip();
            paint_backdrop(cr, backdrop.get(), 0.0, 0.0, cv as f64, cv as f64);
            if let Some(pb) = result.borrow().clone() {
                cr.set_source_pixbuf(&pb, 0.0, 0.0);
                let _ = cr.paint();
            } else if let Some(pb) = doc_src(&doc.borrow()) {
                let p = doc_place(&doc.borrow());
                cr.translate(p.dx, p.dy);
                cr.scale(p.scale, p.scale);
                cr.set_source_pixbuf(&pb, 0.0, 0.0);
                let _ = cr.paint();
            }
            cr.restore().ok();
            thumb_border(cr, w, h, view.get() == ViewMode::Result);
        }
    ));

    // Click either thumb to make the canvas show that view.
    for (thumb, mode) in [(&src_thumb, ViewMode::Source), (&res_thumb, ViewMode::Result)] {
        let g = gtk::GestureClick::new();
        g.connect_pressed(clone!(
            #[strong]
            view,
            #[weak]
            area,
            move |_, _, _, _| {
                view.set(mode);
                area.queue_draw(); // cascades to both thumbs (border restyle)
            }
        ));
        thumb.add_controller(g);
    }

    // Inspect panel — SVG only, and empty otherwise. An SVG states its colours,
    // fonts and structure; a raster only implies them, so there is nothing
    // honest to show for a PNG here.
    let inspect = GBox::new(Orientation::Vertical, 6);
    let inspect_scroll = gtk::ScrolledWindow::new();
    inspect_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    inspect_scroll.set_min_content_height(120);
    inspect_scroll.set_max_content_height(260);
    inspect_scroll.set_child(Some(&inspect));
    inspect_scroll.set_visible(false);
    box_.append(&inspect_scroll);

    // ---- Template row ------------------------------------------------------
    // Disc mask with four corner treatments. Solid / Gradient take their
    // colours from the wells in the Mask row; each well's palette half holds
    // your picks and pinned palettes, so the palettes are still the input.
    // ---- Mask row: which shape, how much, fitted to what -------------------
    // The fill buttons below apply it. Rounded and Chamfer take an amount (a
    // fraction of half the side: Rounded at 100% is the disc); Artwork fits
    // the mask to what is drawn rather than to the canvas.
    let msk = GBox::new(Orientation::Horizontal, 6);
    let msk_lbl = Label::new(Some("Mask"));
    msk_lbl.add_css_class("dim-label");
    msk.append(&msk_lbl);
    let mask_shape = gtk::DropDown::from_strings(&["Disc", "Rounded", "Chamfer"]);
    mask_shape.set_tooltip_text(Some(
        "The shape the fill buttons mask to: a disc, a square with rounded corners, or a square with its corners cut",
    ));
    msk.append(&mask_shape);
    let mask_amount = gtk::Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
    mask_amount.set_value(25.0);
    mask_amount.set_hexpand(true);
    mask_amount.set_draw_value(true);
    mask_amount.set_value_pos(gtk::PositionType::Right);
    mask_amount.set_tooltip_text(Some(
        "Rounded: the corner radius; Chamfer: the corner cut. As a percent of half the side. Rounded at 100% is the disc.",
    ));
    mask_amount.set_visible(false);
    msk.append(&mask_amount);
    let mask_gap = GBox::new(Orientation::Horizontal, 0);
    mask_gap.set_hexpand(true);
    msk.append(&mask_gap);
    mask_shape.connect_selected_notify(clone!(
        #[weak]
        mask_amount,
        #[weak]
        mask_gap,
        move |dd| {
            let amount = dd.selected() != 0;
            mask_amount.set_visible(amount);
            mask_gap.set_visible(!amount);
        }
    ));
    // The fill colours, as the macOS sibling's wells: Colour fills outside the
    // mask; a Gradient runs from the rim colour to the corner colour. Each
    // starts where the Mac's does and is set here, not taken from the last
    // pick — the palette half of each well holds that pick, one click away.
    let w_solid = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Colour fill: what goes outside the mask");
    let w_rim = ColourWell::new(shared, Rgb { r: 0, g: 0, b: 0 }, "Gradient: the colour at the mask's rim");
    let w_corner = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Gradient: the colour at the corners");
    for (text, w) in [("Colour", &w_solid), ("Rim", &w_rim), ("Corner", &w_corner)] {
        let l = Label::new(Some(text));
        l.add_css_class("dim-label");
        msk.append(&l);
        msk.append(&w.widget);
    }
    let mask_fit = gtk::DropDown::from_strings(&["Canvas", "Artwork"]);
    mask_fit.set_tooltip_text(Some(
        "Canvas: the mask fills the canvas. Artwork: the mask fits the square around what is drawn, so a disc over an inset logo is a disc of the logo.",
    ));
    msk.append(&mask_fit);
    box_.append(&msk);

    let tpl = GBox::new(Orientation::Horizontal, 6);
    let tpl_lbl = Label::new(Some("Fill"));
    tpl_lbl.add_css_class("dim-label");
    tpl.append(&tpl_lbl);

    let b_alpha = Button::with_label("Alpha");
    b_alpha.set_tooltip_text(Some("Corners transparent — the honest default for artwork on an unknown background"));
    let b_white = Button::with_label("White");
    let b_solid = Button::with_label("Colour");
    b_solid.set_tooltip_text(Some("Fill outside the mask with the Colour well's colour"));
    let b_grad = Button::with_label("Gradient");
    b_grad.set_tooltip_text(Some(
        "Radial from the rim outward: the Rim well's colour at the rim, the Corner well's at the corners",
    ));
    let b_reset = Button::with_label("Reset");
    b_reset.set_tooltip_text(Some("Back to the original image"));

    for b in [&b_alpha, &b_white, &b_solid, &b_grad, &b_reset, &b_save, &b_save_svg, &b_overwrite] {
        b.set_sensitive(false);
        tpl.append(b);
    }
    tpl.set_visible(false);
    box_.append(&tpl);
    // The mask row shows and hides with the fill row.
    tpl.bind_property("visible", &msk, "visible").sync_create().build();

    // ---- Build row: invert + composited squares (label-artwork primitives) --
    // These COMPOSE with each other and with the disc, each acting on whatever is
    // already on the canvas — so you can stack: square, square, invert, disc.
    let bld = GBox::new(Orientation::Horizontal, 6);
    let bld_lbl = Label::new(Some("Build"));
    bld_lbl.add_css_class("dim-label");
    bld.append(&bld_lbl);

    let b_invert = Button::with_label("Invert");
    b_invert.set_tooltip_text(Some(
        "Invert the colours (RGB). Transparency is left alone — a colour tool inverts the colour, not the shape.",
    ));
    bld.append(&b_invert);

    let b_bg = Button::with_label("+ Background");
    b_bg.set_tooltip_text(Some(
        "Fill BEHIND the picture with the well's colour: the bars Fit leaves, or a disc's transparent corners. \
         The canvas comes out opaque, so a JPEG can be overwritten. To match the cover, pick from it and take Current from the well's palettes.",
    ));
    bld.append(&b_bg);
    let w_bg = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Background colour: what goes behind the picture");
    bld.append(&w_bg.widget);

    let sq_lbl = Label::new(Some("Square"));
    sq_lbl.add_css_class("dim-label");
    bld.append(&sq_lbl);
    // 5–100% of the canvas side. A slider because sizing a square is something
    // you judge by eye, not by typing a number.
    let sq_scale = gtk::Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
    sq_scale.set_value(40.0);
    sq_scale.set_hexpand(true);
    sq_scale.set_draw_value(true);
    sq_scale.set_value_pos(gtk::PositionType::Right);
    sq_scale.set_tooltip_text(Some("Square side, as a percent of the canvas"));
    bld.append(&sq_scale);

    let b_square = Button::with_label("+ Square");
    b_square.set_tooltip_text(Some(
        "Stamp a centred square at this size, in the well's colour. Stamp several, at different sizes, to build a design.",
    ));
    let w_square = ColourWell::new(shared, Rgb { r: 0, g: 0, b: 0 }, "Square colour");
    bld.append(&w_square.widget);
    bld.append(&b_square);

    for b in [&b_invert, &b_bg, &b_square] {
        b.set_sensitive(false);
    }
    sq_scale.set_sensitive(false);
    bld.set_visible(false);
    box_.append(&bld);

    // ---- Border: drawn over the canvas edges, the picture keeps its size ----
    let brd = GBox::new(Orientation::Horizontal, 6);
    let brd_lbl = Label::new(Some("Border"));
    brd_lbl.add_css_class("dim-label");
    brd.append(&brd_lbl);
    let bd_scale = gtk::Scale::with_range(Orientation::Horizontal, 1.0, 200.0, 1.0);
    bd_scale.set_value(20.0);
    bd_scale.set_hexpand(true);
    bd_scale.set_draw_value(true);
    bd_scale.set_value_pos(gtk::PositionType::Right);
    bd_scale.set_format_value_func(|_, v| format!("{v:.0} px"));
    bd_scale.set_tooltip_text(Some("Border width, in pixels of the canvas (arrow keys step by one)"));
    brd.append(&bd_scale);
    let w_border = ColourWell::new(shared, Rgb { r: 255, g: 255, b: 255 }, "Border colour");
    brd.append(&w_border.widget);
    let b_border = Button::with_label("+ Border");
    b_border.set_tooltip_text(Some(
        "Draw a square border over the edges of the canvas, in the well's colour. The picture keeps its size; its edges are covered. \
         To try another width, undo and add it again; a narrower one on top of a wider one makes a double border.",
    ));
    brd.append(&b_border);
    box_.append(&brd);
    // The row comes and goes with the Build row; both need an open image.
    bld.bind_property("visible", &brd, "visible").sync_create().build();

    // ---- Type: words set in a font, exported as outlines (text.rs) ---------
    // + Type adds a step from these controls. While the LAST step is type,
    // the controls edit it live — so you set the words by looking at them —
    // and they follow undo. Otherwise they are the recipe for the next one.
    let typ = GBox::new(Orientation::Vertical, 4);
    let typ_a = GBox::new(Orientation::Horizontal, 6);
    let typ_lbl = Label::new(Some("Type"));
    typ_lbl.add_css_class("dim-label");
    typ_a.append(&typ_lbl);
    let t_words = gtk::TextView::new();
    t_words.set_wrap_mode(gtk::WrapMode::None);
    t_words.set_accepts_tab(false);
    t_words.set_top_margin(4);
    t_words.set_bottom_margin(4);
    t_words.set_left_margin(6);
    t_words.set_right_margin(6);
    t_words.buffer().set_text("n.cover");
    t_words.set_tooltip_text(Some(
        "The words. Enter starts a new line; nothing wraps on its own — a line break here is a decision, not an accident of width.",
    ));
    let t_frame = gtk::Frame::new(None);
    t_frame.set_child(Some(&t_words));
    t_frame.set_hexpand(true);
    typ_a.append(&t_frame);
    let t_font = gtk::FontDialogButton::new(Some(gtk::FontDialog::new()));
    t_font.set_level(gtk::FontLevel::Face);
    t_font.set_use_size(false);
    t_font.set_use_font(true);
    t_font.set_font_desc(&gtk::pango::FontDescription::from_string(&TextSpec::default().font));
    t_font.set_tooltip_text(Some(
        "The font. The size is the slider below — a fraction of the canvas, not points.",
    ));
    typ_a.append(&t_font);
    let t_colour = ColourWell::new(shared, TextSpec::default().colour, "Type colour: your current pick, recent colours and pinned palettes");
    typ_a.append(&t_colour.widget);
    let b_type = Button::with_label("+ Type");
    b_type.set_tooltip_text(Some(
        "Set the words on the canvas, over what is there. Saved as SVG they are outlines, not a font reference, so the file looks the same on a machine without the font.",
    ));
    typ_a.append(&b_type);
    // The words box grows a line at a time; the buttons stay their own size.
    t_font.set_valign(gtk::Align::Center);
    b_type.set_valign(gtk::Align::Center);
    typ_lbl.set_valign(gtk::Align::Center);
    typ.append(&typ_a);

    // Missing font, and whether the controls are editing a step.
    // Shown only when there is something to warn about: a font that is not
    // installed, and is being substituted.
    let t_note = Label::new(None);
    t_note.add_css_class("dim-label");
    t_note.set_xalign(0.0);
    t_note.set_wrap(true);
    t_note.set_visible(false);
    typ.append(&t_note);

    let typ_b = GBox::new(Orientation::Horizontal, 6);
    let labelled = |row: &GBox, text: &str, scale: &gtk::Scale, tip: &str| {
        let l = Label::new(Some(text));
        l.add_css_class("dim-label");
        row.append(&l);
        scale.set_hexpand(true);
        scale.set_draw_value(true);
        scale.set_value_pos(gtk::PositionType::Right);
        scale.set_tooltip_text(Some(tip));
        row.append(scale);
    };
    // Logarithmic: the slider runs over 0…1 and the size is derived from it.
    let t_size = gtk::Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.001);
    t_size.set_value(text_size_slider_position(TextSpec::default().size));
    {
        let canvas = canvas.clone();
        // The size as a percent, and the pixels it comes out at, because that
        // is what a size is known by even when the model is a ratio.
        t_size.set_format_value_func(move |_, v| {
            let size = text_size_from_slider(v);
            format!("{:.0}% \u{b7} {} px", size * 100.0, (size * canvas.get() as f64).round())
        });
    }
    labelled(&typ_b, "Size", &t_size,
        "The em as a fraction of the canvas, so changing the output size scales the type with it. Logarithmic, and it runs past 100%: a letter larger than the square it is cropped by is a deliberate thing to draw.");
    let t_track = gtk::Scale::with_range(Orientation::Horizontal, TEXT_TRACKING_MIN, TEXT_TRACKING_MAX, 0.01);
    t_track.set_value(0.0);
    t_track.set_digits(2);
    labelled(&typ_b, "Tracking", &t_track,
        "Letter spacing, as a fraction of the font size. Negative sets it tight — letters touching is something a monogram does on purpose.");
    let t_lines = gtk::Scale::with_range(Orientation::Horizontal, 0.8, 2.5, 0.01);
    t_lines.set_value(TextSpec::default().line_spacing);
    t_lines.set_digits(2);
    labelled(&typ_b, "Lines", &t_lines, "Line height, as a multiple of the font size. Only matters with more than one line.");
    typ.append(&typ_b);

    // Placement gets its own row: sharing one squeezed six sliders to their
    // knobs. The column scrolls when the page is taller than the window.
    let typ_c = GBox::new(Orientation::Horizontal, 6);
    let pos_lbl = Label::new(Some("Place"));
    pos_lbl.add_css_class("dim-label");
    typ_c.append(&pos_lbl);
    // Nine places: a label's wording lands on one of these far more often than
    // anywhere else. The sliders are for anything between them.
    let t_grid = gtk::Grid::new();
    t_grid.set_row_spacing(2);
    t_grid.set_column_spacing(2);
    t_grid.set_valign(gtk::Align::Center);
    let mut t_places: Vec<(Button, f64, f64)> = Vec::new();
    for (row, y) in [0.25, 0.5, 0.75].into_iter().enumerate() {
        for (col, x) in [0.25, 0.5, 0.75].into_iter().enumerate() {
            let b = Button::new();
            b.set_size_request(18, 12);
            b.add_css_class("type-place");
            b.set_tooltip_text(Some(&format!("Centre the type at {:.0}% across, {:.0}% down", x * 100.0, y * 100.0)));
            t_grid.attach(&b, col as i32, row as i32, 1, 1);
            t_places.push((b, x, y));
        }
    }
    typ_c.append(&t_grid);
    let t_x = gtk::Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.005);
    t_x.set_value(0.5);
    t_x.set_digits(2);
    labelled(&typ_c, "Across", &t_x, "Where the block's centre sits, left to right, as a fraction of the canvas");
    let t_y = gtk::Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.005);
    t_y.set_value(0.5);
    t_y.set_digits(2);
    labelled(&typ_c, "Down", &t_y, "Where the block's centre sits, top to bottom, as a fraction of the canvas");
    typ.append(&typ_c);
    // Shown with the Build row, once there is something to build on.
    bld.bind_property("visible", &typ, "visible").sync_create().build();
    box_.append(&typ);

    let open_in_picker: OpenInPicker = Rc::new(RefCell::new(None));
    let to_picker: FnSlot = Rc::new(RefCell::new(None));
    // Bumped by every Overwrite; Batch folds it into its scope key and recounts.
    let written: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let batch = build_batch(window, shared, canvas.clone(), &size_dd, open_in_picker.clone(), written.clone());

    // Changing the output size RESCALES the framing rather than resetting it —
    // you chose where the picture sits, and that decision survives a size change.
    // Build steps already applied are dropped (Composition::set_canvas), as they
    // always have been.
    size_dd.connect_selected_notify(clone!(
        #[strong]
        canvas,
        #[strong]
        doc,
        #[strong]
        mutate,
        #[strong]
        shared,
        #[weak]
        area,
        move |dd| {
            let want = sane_canvas(
                CANVAS_SIZES
                    .get(dd.selected() as usize)
                    .copied()
                    .unwrap_or(CANVAS_DEFAULT),
            );
            let from = canvas.get();
            if want == from {
                return;
            }
            canvas.set(want);
            {
                let mut s = shared.borrow_mut();
                s.data.canvas = want;
                let _ = save_data(&s.data);
            }
            let next = doc.borrow().clone();
            match next {
                Some(mut d) => {
                    d.set_canvas(want);
                    mutate(d, None);
                }
                None => area.queue_draw(),
            }
        }
    ));

    // Add a build step. Steps stack, each acting on whatever the ones before it
    // left on the canvas — invert an image that already has a square,
    // disc-mask something you inverted, and so on.
    let push_op: Rc<dyn Fn(Operation)> = {
        let doc = doc.clone();
        let mutate = mutate.clone();
        Rc::new(move |op: Operation| {
            let Some(mut d) = doc.borrow().clone() else { return };
            d.ops.push(op);
            mutate(d, None);
        })
    };

    let apply = {
        let push_op = push_op.clone();
        let mask_shape = mask_shape.clone();
        let mask_amount = mask_amount.clone();
        let mask_fit = mask_fit.clone();
        let (w_solid, w_rim, w_corner) = (w_solid.clone(), w_rim.clone(), w_corner.clone());
        Rc::new(move |fill_kind: u8| {
            let fill = match fill_kind {
                0 => OuterFill::Alpha,
                1 => OuterFill::White,
                2 => OuterFill::Solid(w_solid.get()),
                _ => OuterFill::Gradient { inner: w_rim.get(), outer: w_corner.get() },
            };
            // The mask applies to whatever is on the canvas now — the framed
            // source, or a design you have already built up.
            let amount = mask_amount.value() / 100.0;
            let shape = match mask_shape.selected() {
                1 => Mask::Rounded(amount),
                2 => Mask::Chamfer(amount),
                _ => Mask::Disc,
            };
            let fit = if mask_fit.selected() == 1 { MaskFit::Artwork } else { MaskFit::Canvas };
            push_op(Operation::Mask { shape, fill, fit });
        })
    };

    b_invert.connect_clicked(clone!(
        #[strong]
        push_op,
        move |_| push_op(Operation::Invert)
    ));

    b_bg.connect_clicked(clone!(
        #[strong]
        push_op,
        #[strong]
        w_bg,
        move |_| push_op(Operation::Background(w_bg.get()))
    ));

    b_square.connect_clicked(clone!(
        #[strong]
        push_op,
        #[strong]
        w_square,
        #[weak]
        sq_scale,
        move |_| {
            push_op(Operation::Square { frac: sq_scale.value() / 100.0, colour: w_square.get() })
        }
    ));

    b_border.connect_clicked(clone!(
        #[strong]
        push_op,
        #[strong]
        w_border,
        #[weak]
        bd_scale,
        move |_| push_op(Operation::Border { width: bd_scale.value().round() as i32, colour: w_border.get() })
    ));

    // ---- Type behaviour ----
    // The controls as a spec. Fonts come back from the dialog with a size;
    // the slider owns size, so it is dropped from the stored description.
    let type_now: Rc<dyn Fn() -> TextSpec> = {
        let t_words = t_words.clone();
        let t_font = t_font.clone();
        let t_colour = t_colour.clone();
        let (t_size, t_track, t_lines, t_x, t_y) = (t_size.clone(), t_track.clone(), t_lines.clone(), t_x.clone(), t_y.clone());
        Rc::new(move || {
            let buf = t_words.buffer();
            let font = t_font
                .font_desc()
                .map(|mut d| {
                    d.unset_fields(gtk::pango::FontMask::SIZE);
                    d.to_str().to_string()
                })
                .unwrap_or_else(|| TextSpec::default().font);
            TextSpec {
                text: buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string(),
                font,
                size: text_size_from_slider(t_size.value()),
                colour: t_colour.get(),
                x: t_x.value(),
                y: t_y.value(),
                tracking: t_track.value(),
                line_spacing: t_lines.value(),
            }
        })
    };
    // True while the controls are being set FROM the document, so their own
    // change handlers do not turn that into an edit.
    let type_syncing: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    // The row's own label says whether the controls are editing a step:
    // "Type" is a recipe for + Type, "Editing" is the last step, live.
    let type_note: Rc<dyn Fn(Option<&Composition>)> = {
        let t_note = t_note.clone();
        let typ_lbl = typ_lbl.clone();
        let type_now = type_now.clone();
        Rc::new(move |d: Option<&Composition>| {
            let spec = type_now();
            let editing = d.is_some_and(|d| matches!(d.ops.last(), Some(Operation::Text(_))));
            typ_lbl.set_text(if editing { "Editing" } else { "Type" });
            typ_lbl.set_tooltip_text(Some(if editing {
                "These controls are editing the last step, live. + Type adds another."
            } else {
                "Set the controls, then + Type puts the words on the canvas."
            }));
            let missing = !font_is_available(&spec.font);
            if missing {
                t_note.set_text(&format!(
                    "\u{26a0} \u{201c}{}\u{201d} is not installed \u{2014} another face is being substituted.",
                    spec.font
                ));
            }
            t_note.set_visible(missing);
        })
    };
    // A control changed: if the last step is type, it becomes these controls.
    let type_edit: Rc<dyn Fn()> = {
        let doc = doc.clone();
        let mutate = mutate.clone();
        let type_now = type_now.clone();
        let type_syncing = type_syncing.clone();
        let type_note = type_note.clone();
        Rc::new(move || {
            if type_syncing.get() {
                return;
            }
            let cur = doc.borrow().clone();
            match cur {
                Some(mut d) if matches!(d.ops.last(), Some(Operation::Text(_))) => {
                    *d.ops.last_mut().unwrap() = Operation::Text(type_now());
                    mutate(d, Some("type"));
                }
                other => type_note(other.as_ref()),
            }
        })
    };
    *doc_shown.borrow_mut() = Some({
        let type_syncing = type_syncing.clone();
        let type_note = type_note.clone();
        let t_words = t_words.clone();
        let t_font = t_font.clone();
        let t_colour = t_colour.clone();
        let (t_size, t_track, t_lines, t_x, t_y) = (t_size.clone(), t_track.clone(), t_lines.clone(), t_x.clone(), t_y.clone());
        Rc::new(move |d: &Composition| {
            if let Some(Operation::Text(t)) = d.ops.last() {
                type_syncing.set(true);
                let buf = t_words.buffer();
                if buf.text(&buf.start_iter(), &buf.end_iter(), false) != t.text.as_str() {
                    buf.set_text(&t.text);
                }
                let want = gtk::pango::FontDescription::from_string(&t.font);
                if t_font.font_desc().map(|mut f| { f.unset_fields(gtk::pango::FontMask::SIZE); f.to_str().to_string() }) != Some(want.to_str().to_string()) {
                    t_font.set_font_desc(&want);
                }
                t_colour.set(t.colour);
                t_size.set_value(text_size_slider_position(t.size));
                t_track.set_value(t.tracking);
                t_lines.set_value(t.line_spacing);
                t_x.set_value(t.x);
                t_y.set_value(t.y);
                type_syncing.set(false);
            }
            type_note(Some(d));
        })
    });
    *t_colour.on_take.borrow_mut() = Some(type_edit.clone());
    t_words.buffer().connect_changed(clone!(
        #[strong]
        type_edit,
        move |_| type_edit()
    ));
    t_font.connect_font_desc_notify(clone!(
        #[strong]
        type_edit,
        move |_| type_edit()
    ));
    for sc in [&t_size, &t_track, &t_lines, &t_x, &t_y] {
        sc.connect_value_changed(clone!(
            #[strong]
            type_edit,
            move |_| type_edit()
        ));
    }
    for (b, x, y) in &t_places {
        let (x, y) = (*x, *y);
        b.connect_clicked(clone!(
            #[strong]
            type_syncing,
            #[strong]
            type_edit,
            #[weak]
            t_x,
            #[weak]
            t_y,
            move |_| {
                // One edit for both axes, not two.
                type_syncing.set(true);
                t_x.set_value(x);
                t_y.set_value(y);
                type_syncing.set(false);
                type_edit();
            }
        ));
    }
    b_type.connect_clicked(clone!(
        #[strong]
        push_op,
        #[strong]
        type_now,
        #[weak]
        window,
        move |_| {
            let spec = type_now();
            if spec.text.trim().is_empty() {
                return show_error(&window, "Type some words first.");
            }
            push_op(Operation::Text(spec));
        }
    ));

    for (b, kind) in [(&b_alpha, 0u8), (&b_white, 1), (&b_solid, 2), (&b_grad, 3)] {
        let apply = apply.clone();
        b.connect_clicked(move |_| apply(kind));
    }
    b_reset.connect_clicked(clone!(
        #[strong]
        doc,
        #[strong]
        mutate,
        move |_| {
            let Some(mut d) = doc.borrow().clone() else { return };
            d.clear_build();
            mutate(d, None);
        }
    ));
    b_save.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        doc,
        #[strong]
        name,
        move |_| {
            let Some(d) = doc.borrow().clone() else { return };
            let pb = match render_for_write(&d) {
                Ok(pb) => pb,
                Err(e) => return show_error(&window, &format!("Save failed: {e:#}")),
            };
            let stem = name
                .borrow()
                .rsplit_once('.')
                .map(|(a, _)| a.to_string())
                .unwrap_or_else(|| name.borrow().clone());
            let dlg = gtk::FileDialog::builder()
                .title("Save image")
                .initial_name(format!("{stem}-out.png"))
                .build();
            dlg.save(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    move |res| {
                        let Ok(file) = res else { return };
                        let Some(path) = file.path() else { return };
                        // Always PNG: the mask's whole point is alpha, and JPEG
                        // has none.
                        if let Err(e) = pb.savev(&path, "png", &[]) {
                            show_error(&window, &format!("Save failed: {e}"));
                        }
                    }
                ),
            );
        }
    ));
    b_save_svg.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        doc,
        #[strong]
        name,
        move |_| {
            let Some(d) = doc.borrow().clone() else { return };
            let svg = match render_vector(&d) {
                Ok(t) => t,
                Err(e) => return show_error(&window, &format!("No SVG: {e:#}")),
            };
            let stem = name
                .borrow()
                .rsplit_once('.')
                .map(|(a, _)| a.to_string())
                .unwrap_or_else(|| name.borrow().clone());
            let dlg = gtk::FileDialog::builder()
                .title("Save SVG")
                .initial_name(format!("{stem}-out.svg"))
                .build();
            dlg.save(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    move |res| {
                        let Ok(file) = res else { return };
                        let Some(path) = file.path() else { return };
                        if let Err(e) = fs::write(&path, &svg) {
                            show_error(&window, &format!("Save failed: {e}"));
                        }
                    }
                ),
            );
        }
    ));
    b_template.connect_toggled(clone!(
        #[strong]
        doc,
        #[strong]
        mutate,
        move |t| {
            let Some(mut d) = doc.borrow().clone() else { return };
            if d.is_template() == t.is_active() {
                return; // the document already says so (undo, a new file)
            }
            d.set_template(t.is_active());
            mutate(d, None);
        }
    ));
    // Overwrite the ORIGINAL file. Irreversible, and often a file in the music
    // library, so it asks first — the one place this tool writes over something
    // it did not create.
    b_overwrite.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        doc,
        #[strong]
        src_path,
        #[strong]
        written,
        move |_| {
            let Some(d) = doc.borrow().clone() else { return };
            let Some(path) = src_path.borrow().clone() else { return };
            if !src_can_overwrite(&Some(path.clone())) {
                return;
            }
            let pb = match render_for_write(&d) {
                Ok(pb) => pb,
                Err(e) => return show_error(&window, &format!("Overwrite failed: {e:#}")),
            };
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("this file")
                .to_string();
            let (sw, sh) = (d.source.raster.width(), d.source.raster.height());
            let is_png = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("png"));
            let kind = if is_png { "PNG" } else { "JPEG at quality 92" };
            let dlg = gtk::AlertDialog::builder()
                .modal(true)
                .message(format!("Overwrite {name}?"))
                .detail(format!(
                    "This replaces the original ({sw} \u{d7} {sh}) with the result as shown \
                     ({0} \u{d7} {0}, {kind}). It cannot be undone.",
                    pb.width()
                ))
                .buttons(["Cancel", "Overwrite"])
                .cancel_button(0)
                .default_button(0)
                .build();
            dlg.choose(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    #[strong]
                    written,
                    move |res| {
                        if res.ok() != Some(1) {
                            return; // Cancel, Esc, or error
                        }
                        match overwrite_in_place(&pb, &path) {
                            // Batch's grid and counts read the files; tell it
                            // one changed, so it recounts when you go back.
                            Ok(()) => written.set(written.get() + 1),
                            Err(e) => show_error(&window, &format!("Overwrite failed: {e:#}")),
                        }
                    }
                ),
            );
        }
    ));

    let rebuild_inspect = {
        let svg = svg.clone();
        let inspect = inspect.clone();
        let inspect_scroll = inspect_scroll.clone();
        let shared = shared.clone();
        let window = window.clone();
        move || {
            while let Some(c) = inspect.first_child() {
                inspect.remove(&c);
            }
            let Some(info) = svg.borrow().as_ref().map(clone_info) else {
                inspect_scroll.set_visible(false);
                return;
            };
            inspect_scroll.set_visible(true);

            let facts = Label::new(Some(&format!(
                "viewBox {}   ·   {} gradient{}   ·   {}",
                info.view_box.as_deref().unwrap_or("—"),
                info.gradients,
                if info.gradients == 1 { "" } else { "s" },
                info.elements
                    .iter()
                    .take(5)
                    .map(|(t, n)| format!("{n}×{t}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
            facts.add_css_class("dim-label");
            facts.set_xalign(0.0);
            facts.set_wrap(true);
            inspect.append(&facts);

            if !info.fonts.is_empty() {
                let l = Label::new(Some(&format!("fonts: {}", info.fonts.join(", "))));
                l.set_xalign(0.0);
                l.set_wrap(true);
                inspect.append(&l);
            }
            if !info.texts.is_empty() {
                let l = Label::new(Some(&format!("text: “{}”", info.texts.join("” “"))));
                l.set_xalign(0.0);
                l.set_wrap(true);
                l.add_css_class("dim-label");
                inspect.append(&l);
            }

            if !info.colors.is_empty() {
                let head = Label::new(Some(&format!(
                    "{} declared colour{} (click to pick)",
                    info.colors.len(),
                    if info.colors.len() == 1 { "" } else { "s" }
                )));
                head.set_xalign(0.0);
                head.add_css_class("dim-label");
                inspect.append(&head);

                let chips = gtk::FlowBox::new();
                chips.set_selection_mode(gtk::SelectionMode::None);
                chips.set_max_children_per_line(12);
                for (c, n) in info.colors.iter().copied() {
                    let sw = DrawingArea::new();
                    sw.set_content_width(28);
                    sw.set_content_height(28);
                    sw.set_draw_func(move |_, cr, w, h| {
                        cr.set_source_rgb(
                            c.r as f64 / 255.0,
                            c.g as f64 / 255.0,
                            c.b as f64 / 255.0,
                        );
                        cr.rectangle(0.0, 0.0, w as f64, h as f64);
                        let _ = cr.fill();
                    });
                    sw.set_tooltip_text(Some(&format!(
                        "{} — used {n}× (declared in the file, not sampled)",
                        c.hex()
                    )));
                    let g = gtk::GestureClick::new();
                    g.connect_pressed(clone!(
                        #[strong]
                        shared,
                        #[weak]
                        window,
                        move |_, _, _, _| {
                            {
                                let mut s = shared.borrow_mut();
                                s.current = Some(c);
                                s.data.history.retain(|x| *x != c);
                                s.data.history.insert(0, c);
                                s.data.history.truncate(HISTORY_LIMIT);
                                let _ = save_data(&s.data);
                            }
                            let s = shared.borrow();
                            refresh_swatch(&s);
                            refresh_code(&s);
                            refresh_history_ui(&s, &window, &shared);
                            copy_to_clipboard(&window, &c.format(s.data.format));
                        }
                    ));
                    sw.add_controller(g);
                    chips.append(&sw);
                }
                inspect.append(&chips);
            }
        }
    };

    let rebuild_inspect = Rc::new(rebuild_inspect);

    // The ONE place a loaded image becomes what is on the canvas — pixbuf, name,
    // any SVG facts, framing, and every control switched live. Open, Blank and
    // the folder browser all funnel through here, so they cannot drift: whatever
    // one of them enables, they all do. `tip` is the full path for the hover, or
    // None for a synthetic canvas that has no path.
    let set_image: Rc<dyn Fn(gdk_pixbuf::Pixbuf, String, Option<SvgInfo>, Option<String>)> = {
        let canvas = canvas.clone();
        let show_doc = show_doc.clone();
        let history = history.clone();
        let sync_history = sync_history.clone();
        let svg = svg.clone();
        let name = name.clone();
        let rebuild_inspect = rebuild_inspect.clone();
        let ctl = ctl.clone();
        let b_grid = b_grid.clone();
        let b_fit = b_fit.clone();
        let b_75 = b_75.clone();
        let b_50 = b_50.clone();
        let b_cover = b_cover.clone();
        let b_centre = b_centre.clone();
        let b_11 = b_11.clone();
        let pal_btn = pal_btn.clone();
        let tpl = tpl.clone();
        let b_alpha = b_alpha.clone();
        let b_white = b_white.clone();
        let b_solid = b_solid.clone();
        let b_grad = b_grad.clone();
        let b_reset = b_reset.clone();
        let bld = bld.clone();
        let b_invert = b_invert.clone();
        let b_square = b_square.clone();
        let b_bg = b_bg.clone();
        let sq_scale = sq_scale.clone();
        let src_path = src_path.clone();
        let file_lbl = file_lbl.clone();
        let view = view.clone();
        Rc::new(move |pb: gdk_pixbuf::Pixbuf, nm: String, info: Option<SvgInfo>, tip: Option<String>| {
            let (pw, ph) = (pb.width(), pb.height());
            let is_svg = info.is_some();
            file_lbl.set_text(&format!("{nm}  \u{b7}  {pw}\u{d7}{ph}"));
            file_lbl.set_tooltip_text(tip.as_deref());
            pal_btn.set_label(if is_svg { "Palette from SVG" } else { "Palette from image" });
            pal_btn.set_tooltip_text(Some(if is_svg {
                "The colours the file DECLARES \u{2014} exact, not sampled"
            } else {
                "The image's dominant colours, quantised from its pixels"
            }));
            *name.borrow_mut() = nm;
            *svg.borrow_mut() = info;
            // The path is the Overwrite target; a Blank canvas (tip None) has none.
            // Set before `mutate`, which reads it for Overwrite's sensitivity.
            *src_path.borrow_mut() = tip.as_deref().map(PathBuf::from);
            view.set(ViewMode::Result); // a fresh image: Result == the framed source
            // A new document: the source covering the canvas, no build steps.
            // It also turns Save and Overwrite off — nothing built, nothing to
            // write. Not an edit, so not undoable: it starts a new history.
            // (Undo back into the previous file would be a surprise, and its
            // Overwrite target is already gone.)
            history.borrow_mut().clear();
            let mut d = Composition::new(pb, canvas.get());
            // An SVG keeps its file, so Save and Overwrite redraw it at the
            // placed size rather than resample the first raster.
            if is_svg {
                d.source.svg = tip.as_deref().map(PathBuf::from);
            }
            // Blank has no file and a vector form of its own: white, or (Clear)
            // nothing at all.
            let nm = name.borrow().clone();
            d.source.blank = tip.is_none() && (nm == "blank" || nm == "clear");
            d.source.clear = tip.is_none() && nm == "clear";
            show_doc(d);
            sync_history();
            ctl.set_visible(true);
            b_grid.set_sensitive(true);
            for b in [&b_fit, &b_75, &b_50, &b_cover, &b_centre, &b_11] {
                b.set_sensitive(true);
            }
            pal_btn.set_sensitive(true);
            tpl.set_visible(true);
            for b in [&b_alpha, &b_white, &b_solid, &b_grad, &b_reset] {
                b.set_sensitive(true);
            }
            bld.set_visible(true);
            b_invert.set_sensitive(true);
            b_square.set_sensitive(true);
            b_bg.set_sensitive(true);
            sq_scale.set_sensitive(true);
            rebuild_inspect();
        })
    };

    // Show the browse-list entry at `i` (wrapping is the caller's job) and update
    // the position readout. The list drives it, so the same nav will later serve
    // the published manifest's covers, not only a folder.
    let show_index: Rc<dyn Fn(usize)> = {
        let browse = browse.clone();
        let browse_idx = browse_idx.clone();
        let set_image = set_image.clone();
        let nav_lbl = nav_lbl.clone();
        let window = window.clone();
        Rc::new(move |i: usize| {
            let (path, total) = {
                let list = browse.borrow();
                if list.is_empty() {
                    return;
                }
                let i = i % list.len();
                (list[i].clone(), list.len())
            };
            match load_image_file(&path) {
                Ok((pb, nm, info)) => {
                    let i = i % total;
                    browse_idx.set(i);
                    nav_lbl.set_text(&format!("{} / {total}  \u{b7}  {nm}", i + 1));
                    set_image(pb, nm, info, Some(path.to_string_lossy().into_owned()));
                }
                // A broken file mid-scroll should not stop the scroll; say which.
                Err(e) => show_error(&window, &format!("{e:#}")),
            }
        })
    };

    open_btn.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        set_image,
        #[strong]
        browse,
        #[weak]
        nav,
        move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Images (PNG / SVG / JPEG / WebP)"));
            for p in ["*.png", "*.svg", "*.jpg", "*.jpeg", "*.webp"] {
                filter.add_pattern(p);
            }
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dlg = gtk::FileDialog::builder()
                .title("Open image")
                .filters(&filters)
                .build();
            dlg.open(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    #[strong]
                    set_image,
                    #[strong]
                    browse,
                    #[weak]
                    nav,
                    move |res| {
                        let Ok(file) = res else { return };
                        let Some(path) = file.path() else { return };
                        match load_image_file(&path) {
                            Ok((pb, nm, info)) => {
                                set_image(pb, nm, info, Some(path.to_string_lossy().into_owned()));
                                // A single Open leaves browse mode.
                                browse.borrow_mut().clear();
                                nav.set_visible(false);
                            }
                            Err(e) => show_error(&window, &format!("{e:#}")),
                        }
                    }
                ),
            );
        }
    ));

    browse_btn.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        browse,
        #[strong]
        show_index,
        #[weak]
        nav,
        #[weak]
        area,
        move |_| {
            let dlg = gtk::FileDialog::builder()
                .title("Browse a folder of images")
                .build();
            dlg.select_folder(
                Some(&window),
                gio::Cancellable::NONE,
                clone!(
                    #[weak]
                    window,
                    #[strong]
                    browse,
                    #[strong]
                    show_index,
                    #[weak]
                    nav,
                    #[weak]
                    area,
                    move |res| {
                        let Ok(f) = res else { return };
                        let Some(dir) = f.path() else { return };
                        let mut imgs = Vec::new();
                        let _ = find_images(&dir, "", &mut imgs);
                        imgs.sort();
                        if imgs.is_empty() {
                            show_error(&window, "No images in that folder.");
                            return;
                        }
                        *browse.borrow_mut() = imgs;
                        nav.set_visible(true);
                        show_index(0);
                        // Focus the canvas so the arrow keys drive the scroll.
                        area.grab_focus();
                    }
                ),
            );
        }
    ));

    // Prev/Next wrap — scrolling a collection should not dead-end at the last
    // cover. The buttons are the reliable path; the arrow keys mirror them.
    let step = {
        let browse = browse.clone();
        let browse_idx = browse_idx.clone();
        let show_index = show_index.clone();
        Rc::new(move |forward: bool| {
            let n = browse.borrow().len();
            if n == 0 {
                return;
            }
            let cur = browse_idx.get();
            let i = if forward { (cur + 1) % n } else { (cur + n - 1) % n };
            show_index(i);
        })
    };
    b_prev.connect_clicked(clone!(
        #[strong]
        step,
        move |_| step(false)
    ));
    b_next.connect_clicked(clone!(
        #[strong]
        step,
        move |_| step(true)
    ));

    // Batch's grid opens here: its files become the browse list, so ← → walk
    // the grid in its order, and the nav reads "41 / 241 · cover.jpg".
    *open_in_picker.borrow_mut() = Some({
        let browse = browse.clone();
        let show_index = show_index.clone();
        let nav = nav.clone();
        let area = area.clone();
        let to_picker = to_picker.clone();
        Rc::new(move |paths: Vec<PathBuf>, i: usize| {
            *browse.borrow_mut() = paths;
            nav.set_visible(true);
            if let Some(go) = to_picker.borrow().clone() {
                go();
            }
            show_index(i);
            area.grab_focus();
        })
    });

    // Arrow keys on the canvas mirror the buttons while browsing. On the canvas,
    // not the window, so they cannot fight the slider's own left/right or steal
    // keys from the batch filter entry.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(clone!(
        #[strong]
        step,
        #[strong]
        browse,
        move |_, key, _, _| {
            if browse.borrow().is_empty() {
                return glib::Propagation::Proceed;
            }
            match key {
                gtk::gdk::Key::Left => {
                    step(false);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Right => {
                    step(true);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        }
    ));
    area.set_focusable(true);
    area.add_controller(keys);

    // Blank goes through the SAME set_image path a file does — it just
    // synthesises the pixbuf instead of reading one. The source is a generous
    // flat white; scaling flat white costs nothing and never degrades. No path,
    // so no hover tooltip. A blank also leaves browse mode.
    for (b, clear) in [(&blank_white, false), (&blank_clear, true)] {
        b.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            set_image,
            #[strong]
            browse,
            #[weak]
            nav,
            #[weak]
            blank_pop,
            move |_| {
                blank_pop.popdown();
                let made = if clear { clear_canvas(1000) } else { blank_canvas(1000) };
                match made {
                    Ok(pb) => {
                        set_image(pb, if clear { "clear" } else { "blank" }.to_string(), None, None);
                        browse.borrow_mut().clear();
                        nav.set_visible(false);
                    }
                    Err(e) => show_error(&window, &format!("Could not create a blank canvas: {e}")),
                }
            }
        ));
    }

    pal_btn.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        doc,
        #[strong]
        name,
        #[strong]
        svg,
        #[strong]
        shared,
        move |_| {
            let Some(pb) = doc_src(&doc.borrow()) else {
                return;
            };
            // An SVG's colours are STATED. Sampling its pixels instead would be
            // guessing at an answer the file already gives — and would invent
            // anti-aliased in-between tones that the artwork does not use.
            let colors: Vec<Rgb> = match svg.borrow().as_ref() {
                Some(info) => info.colors.iter().map(|(c, _)| *c).collect(),
                None => dominant_colors(&pb, 12),
            };
            if colors.is_empty() {
                show_error(&window, "No colours found.");
                return;
            }
            {
                let mut s = shared.borrow_mut();
                s.data.palettes.push(Palette {
                    name: name.borrow().clone(),
                    colors: colors.into_iter().map(Swatch::new).collect(),
                });
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_palettes_all(&s, &window, &shared);
        }
    ));

    box_.set_hexpand(true);

    // The right rail: a thin full-height strip, Source over Result, each a
    // thumbnail you click to put on the canvas.
    let rail = GBox::new(Orientation::Vertical, 6);
    rail.set_width_request(THUMB + 20);
    let rail_head = Label::new(Some("View"));
    rail_head.add_css_class("section-head");
    rail_head.set_xalign(0.0);
    rail.append(&rail_head);
    for (label, thumb, tip) in [
        ("Source", &src_thumb, "The raw image, as loaded"),
        ("Result", &res_thumb, "What you have built — the composite that would be saved"),
    ] {
        let l = Label::new(Some(label));
        l.add_css_class("dim-label");
        l.set_xalign(0.0);
        thumb.set_tooltip_text(Some(tip));
        rail.append(&l);
        rail.append(thumb);
    }

    // The rail and its separator hide together, sliding out to the right,
    // so the canvas takes the width.
    let rail_box = GBox::new(Orientation::Horizontal, 12);
    rail_box.append(&Separator::new(Orientation::Vertical));
    rail_box.append(&rail);
    let rail_rev = gtk::Revealer::new();
    rail_rev.set_transition_type(gtk::RevealerTransitionType::SlideLeft);
    rail_rev.set_child(Some(&rail_box));
    rail_rev.set_reveal_child(true);

    let split = GBox::new(Orientation::Horizontal, 12);
    split.append(&box_);
    split.append(&rail_rev);
    ImageView { editor: split, batch, rail: rail_rev, to_picker }
}

fn export_palette(window: &ApplicationWindow, shared: &SharedState, idx: usize) {
    let pal = match shared.borrow().data.palettes.get(idx).cloned() {
        Some(p) => p,
        None => return,
    };
    let dlg = gtk::FileDialog::builder()
        .title(format!("Export palette: {}", pal.name))
        .initial_name(format!("{}.gpl", sanitize(&pal.name)))
        .build();
    dlg.save(
        Some(window),
        gio::Cancellable::NONE,
        clone!(
            #[weak]
            window,
            move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                let result = match path.extension().and_then(|s| s.to_str()) {
                    Some("css") => write_css(&path, &pal),
                    Some("json") => write_json(&path, &pal),
                    _ => write_gpl(&path, &pal),
                };
                if let Err(e) = result {
                    show_error(&window, &format!("Export failed: {e}"));
                }
            }
        ),
    );
}

/// GTK4 has a real CSS engine, so the styling lives here rather than being
/// hand-rolled in draw calls. Selectors, custom classes, spacing, borders — all
/// of it. Rust is not the constraint; GTK is the toolkit.
const APP_CSS: &str = "
  /* A darker ground than the theme's grey — not black — so the small, dim text
     reads against it. Both the named colours (for themed widgets: cards,
     popovers, entries) and the window/headerbar nodes directly, since a theme
     might paint those without the named colour. */
  @define-color window_bg_color #171717;
  @define-color view_bg_color #121212;
  @define-color headerbar_bg_color #1d1d1d;
  @define-color card_bg_color #1f1f1f;
  @define-color popover_bg_color #1d1d1d;
  window, window.background { background-color: #171717; }
  headerbar { background-color: #1d1d1d; }

  /* Lift the dim/secondary text a notch. The theme dims it to ~0.55, which is
     too faint on the darker ground; 0.74 brightens it a fraction without taking
     it to full white. */
  .dim-label { opacity: 0.74; }

  .section-head { font-weight: 700; }
  /* The Type section's nine places: small cells, not full buttons. */
  button.type-place { min-width: 16px; min-height: 10px; padding: 0; }
  /* Monochrome accents (the suite's default for new apps). A linked group
     of toggles (the header switch, HEX / RGB / HSL, Batch's scope) shows
     the chosen one inverted: the text colour as ground, the label or icon in
     the window's ground colour. The theme's own checked state is only a
     shade off the rest. The theme's green suggested-action buttons (Copy, Pick
     Color, Run, Start editing, New palette) take the same inversion.
     @theme_* names: Yaru does not define @window_fg_color. */
  .mono-toggles > button:checked,
  .mono-toggles > button:checked:hover,
  button.suggested-action {
    background: @theme_fg_color;
    background-image: none;
    color: @theme_bg_color;
    border-color: @theme_fg_color;
  }
  button.suggested-action:hover { background: alpha(@theme_fg_color, 0.85); }
  button.suggested-action:active { background: alpha(@theme_fg_color, 0.70); }
  button.suggested-action:disabled {
    background: alpha(@theme_fg_color, 0.25);
    color: alpha(@theme_bg_color, 0.8);
  }
  .help-card {
    background: alpha(@accent_bg_color, 0.08);
    border: 1px solid alpha(@accent_bg_color, 0.30);
    border-radius: 10px;
    padding: 14px 16px;
  }
  .canvas-frame { border-radius: 6px; }
  expander title { padding: 2px 0; }
  /* Swatches must touch: the theme pads flowboxchild, which shows as a gap
     between squares even with the FlowBox's own spacing at zero. */
  .swatch-flow > flowboxchild { padding: 0; margin: 0; min-width: 0; min-height: 0; }
";

fn install_css() {
    let p = gtk::CssProvider::new();
    p.load_from_string(APP_CSS);
    if let Some(d) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &d,
            &p,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Where the image is actually drawn inside the widget: fit to the box,
/// preserve aspect, centre. Returned so a click can be mapped back to a pixel —
/// the draw and the hit-test MUST agree, so they share this one function rather
/// than each doing their own arithmetic.
fn fitted(pw: f64, ph: f64, ww: f64, wh: f64) -> (f64, f64, f64) {
    let scale = (ww / pw).min(wh / ph).min(8.0); // don't magnify past 8x
    let dw = pw * scale;
    let dh = ph * scale;
    ((ww - dw) / 2.0, (wh - dh) / 2.0, scale)
}

/// What is under a widget point `(px, py)` on the canvas area of size `(aw, ah)`:
/// the coordinate (canvas px in Result view, image px in Source view) and the
/// colour there, if a pixel exists. The single mapping used by BOTH the hover
/// crosshair readout and click-to-pick, so what you hover is what you pick.
/// The preview backdrop: what the canvas's transparent pixels are seen
/// against. Preview only — see `paint_backdrop`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Backdrop {
    /// The checkerboard already behind everything: nothing extra to paint.
    Checker,
    Grey,
    Black,
    White,
    Colour(Rgb),
}

/// Fill the rectangle with the backdrop, if it is anything but the checker.
/// Called by the canvas and the Result thumbnail, never by a renderer: the
/// backdrop is a viewing condition, and a file that contained it would be
/// wrong in exactly the way the backdrop exists to reveal.
fn paint_backdrop(cr: &gtk::cairo::Context, b: Backdrop, x: f64, y: f64, w: f64, h: f64) {
    let (r, g, bl) = match b {
        Backdrop::Checker => return,
        Backdrop::Grey => (0.5, 0.5, 0.5),
        Backdrop::Black => (0.0, 0.0, 0.0),
        Backdrop::White => (1.0, 1.0, 1.0),
        Backdrop::Colour(c) => (c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0),
    };
    cr.set_source_rgb(r, g, bl);
    cr.rectangle(x, y, w, h);
    let _ = cr.fill();
}

/// The open document's source pixels, if a document is open.
fn doc_src(doc: &Option<Composition>) -> Option<gdk_pixbuf::Pixbuf> {
    doc.as_ref().map(|d| d.source.raster.clone())
}

/// Where the open document's source sits (identity when nothing is open).
fn doc_place(doc: &Option<Composition>) -> Placement {
    doc.as_ref()
        .map(|d| d.placement())
        .unwrap_or(Placement { dx: 0.0, dy: 0.0, scale: 1.0 })
}

fn pixel_under(
    px: f64,
    py: f64,
    aw: f64,
    ah: f64,
    view: ViewMode,
    canvas: i32,
    out: &Option<gdk_pixbuf::Pixbuf>,
    src: &Option<gdk_pixbuf::Pixbuf>,
    place: Placement,
) -> Option<(i32, i32, Rgb)> {
    let rgb_at = |pb: &gdk_pixbuf::Pixbuf, x: i32, y: i32| {
        let bytes = unsafe { pb.pixels() };
        let (r, g, b, _) = sample(pb, bytes, x, y);
        Rgb { r, g, b }
    };
    match view {
        ViewMode::Source => {
            let pb = src.as_ref()?;
            let (ox, oy, sc) = fitted(pb.width() as f64, pb.height() as f64, aw, ah);
            let ix = ((px - ox) / sc).floor() as i32;
            let iy = ((py - oy) / sc).floor() as i32;
            if ix < 0 || iy < 0 || ix >= pb.width() || iy >= pb.height() {
                return None;
            }
            Some((ix, iy, rgb_at(pb, ix, iy)))
        }
        ViewMode::Result => {
            // Widget -> canvas: the canvas square is what is fitted in Result view.
            let (ox, oy, sc) = fitted(canvas as f64, canvas as f64, aw, ah);
            let cx = ((px - ox) / sc).floor() as i32;
            let cy = ((py - oy) / sc).floor() as i32;
            if cx < 0 || cy < 0 || cx >= canvas || cy >= canvas {
                return None;
            }
            if let Some(o) = out {
                // The applied result is canvas-sized: sample it directly.
                return Some((cx, cy, rgb_at(o, cx, cy)));
            }
            // No result yet: the canvas shows the PLACED source, so invert the
            // placement to find the source pixel. Off the source = transparent =
            // no colour, but the coordinate is still valid.
            let pb = src.as_ref()?;
            let sx = ((cx as f64 - place.dx) / place.scale).floor() as i32;
            let sy = ((cy as f64 - place.dy) / place.scale).floor() as i32;
            if sx < 0 || sy < 0 || sx >= pb.width() || sy >= pb.height() {
                return None;
            }
            Some((cx, cy, rgb_at(pb, sx, sy)))
        }
    }
}

/// The TradingView-style crosshair: dashed guide lines tracking the pointer
/// across the whole canvas, plus a small readout of the position and the colour
/// underneath — the precision layer for editing / drawing / selecting.
fn draw_crosshair(
    cr: &gtk::cairo::Context,
    w: f64,
    h: f64,
    px: f64,
    py: f64,
    info: Option<(i32, i32, Rgb)>,
) {
    // Guides — full-width and full-height dashed lines through the pointer.
    cr.save().ok();
    cr.set_line_width(1.0);
    cr.set_dash(&[4.0, 4.0], 0.0);
    cr.set_source_rgba(0.95, 0.95, 1.0, 0.55);
    let (gx, gy) = (px.floor() + 0.5, py.floor() + 0.5);
    cr.move_to(gx, 0.0);
    cr.line_to(gx, h);
    cr.move_to(0.0, gy);
    cr.line_to(w, gy);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    cr.restore().ok();

    // Readout chip — coordinate + colour, offset off the pointer and clamped so
    // it never runs off the edge.
    let Some((x, y, c)) = info else { return };
    let text = format!("{x},{y}  {}", c.hex());
    cr.select_font_face(
        "monospace",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Normal,
    );
    cr.set_font_size(12.0);
    let tw = cr.text_extents(&text).map(|e| e.width()).unwrap_or(90.0);
    let (sw, pad) = (14.0, 6.0);
    let (bw, bh) = (pad + sw + 6.0 + tw + pad, 22.0);
    let mut bx = px + 14.0;
    let mut by = py + 14.0;
    if bx + bw > w {
        bx = (px - 14.0 - bw).max(2.0);
    }
    if by + bh > h {
        by = (py - 14.0 - bh).max(2.0);
    }
    cr.set_source_rgba(0.05, 0.05, 0.06, 0.85);
    cr.rectangle(bx, by, bw, bh);
    let _ = cr.fill();
    cr.set_source_rgb(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0);
    cr.rectangle(bx + pad, by + (bh - sw) / 2.0, sw, sw);
    let _ = cr.fill();
    cr.set_source_rgba(0.95, 0.95, 0.97, 1.0);
    cr.move_to(bx + pad + sw + 6.0, by + bh - 7.0);
    let _ = cr.show_text(&text);
}

/// The transparency checkerboard behind a rail thumbnail.
fn thumb_checker(cr: &gtk::cairo::Context, w: i32, h: i32) {
    let (w, h) = (w as f64, h as f64);
    let sq = 10.0;
    cr.set_source_rgb(0.16, 0.16, 0.17);
    let _ = cr.paint();
    cr.set_source_rgb(0.21, 0.21, 0.22);
    let (mut y, mut row) = (0.0, 0);
    while y < h {
        let mut x = if row % 2 == 0 { 0.0 } else { sq };
        while x < w {
            cr.rectangle(x, y, sq, sq);
            x += sq * 2.0;
        }
        y += sq;
        row += 1;
    }
    let _ = cr.fill();
}

/// A thumbnail's border — bright cyan (the app's "active" colour, same as the
/// snap guides) when this is the selected view, faint otherwise.
fn thumb_border(cr: &gtk::cairo::Context, w: i32, h: i32, selected: bool) {
    let (w, h) = (w as f64, h as f64);
    if selected {
        cr.set_source_rgba(0.2, 0.85, 1.0, 0.95);
        cr.set_line_width(2.0);
        cr.rectangle(1.0, 1.0, w - 2.0, h - 2.0);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.2);
        cr.set_line_width(1.0);
        cr.rectangle(0.5, 0.5, w - 1.0, h - 1.0);
    }
    let _ = cr.stroke();
}

// ---------- image view ----------
//
// A viewer for release artwork (PNG / SVG / JPEG), so a cover can be
// interrogated for colour in the same place the palettes live. Two jobs:
//
//   1. CLICK A PIXEL -> that colour becomes the current colour, flowing into the
//      history and palettes exactly as an X11 screen pick does. The app already
//      knew how to pick from the screen; it could not pick from a file.
//   2. EXTRACT A PALETTE -> quantise the image down to its dominant colours and
//      save them as a named palette.
//
// SVG works because librsvg's gdk-pixbuf loader is installed. (The rsvg-convert
// BINARY is not — that is a separate trap, and why `make icons` mangles
// gradients — but the library is what GTK needs.)

// ---------- main UI build ----------

fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("n.cover")
        // Wide enough for controls + a usable image area side by side.
        .default_width(1000)
        .default_height(720)
        .build();

    let header = HeaderBar::new();
    // The view switcher, as the title. Two linked toggles reading Picker /
    // Palettes — the same segmented-control idea the suite's Tauri apps use for
    // their nav, so a second view has an obvious home in the chrome rather than a
    // button buried in a section.
    let view_switch = GBox::new(Orientation::Horizontal, 0);
    view_switch.add_css_class("linked");
    view_switch.add_css_class("mono-toggles");
    let view_pick = ToggleButton::with_label("Edit");
    let view_batch = ToggleButton::with_label("Batch");
    view_batch.set_group(Some(&view_pick));
    let view_pal = ToggleButton::with_label("Palettes");
    view_pal.set_group(Some(&view_pick));
    // Help is a page like the others, so it sits in the same switch.
    let view_help = ToggleButton::new();
    view_help.set_icon_name("help-about-symbolic");
    view_help.set_tooltip_text(Some("Quick start: what this app can do"));
    view_help.set_group(Some(&view_pick));
    view_pick.set_active(true);
    view_switch.append(&view_pick);
    view_switch.append(&view_batch);
    view_switch.append(&view_pal);
    view_switch.append(&view_help);

    // The Picker page's two side columns, each shown or hidden from the
    // header, where the toggle stays reachable when its column is gone.
    // The app and its version, top left, where the suite's Tauri apps put
    // their identity chip. Plain text in the header's own font here (GTK, not
    // a web view). major.minor.patch only; any suffix goes to the tooltip,
    // the suite's rule, so the width holds from release to release.
    let version = env!("CARGO_PKG_VERSION");
    let ident = Label::new(Some(&format!("ncover {}", short_version(version))));
    ident.set_tooltip_text(Some(&format!("n.cover v{version}")));
    ident.set_margin_start(6);
    ident.set_margin_end(6);
    header.pack_start(&ident);
    let colours_btn = ToggleButton::new();
    colours_btn.set_icon_name("sidebar-show-symbolic");
    colours_btn.set_tooltip_text(Some("Show or hide the colours column"));
    header.pack_start(&colours_btn);
    let rail_btn = ToggleButton::new();
    rail_btn.set_icon_name("sidebar-show-right-symbolic");
    rail_btn.set_tooltip_text(Some("Show or hide the Source / Result rail"));
    header.set_title_widget(Some(&view_switch));

    header.pack_end(&rail_btn);

    window.set_titlebar(Some(&header));

    let outer = GBox::new(Orientation::Vertical, 12);
    // No margins here: `columns` (below) owns the window padding now that this
    // is the left column rather than the whole window.
    outer.set_margin_end(6); // breathing room before the scrollbar

    // top: swatch + code
    let top = GBox::new(Orientation::Horizontal, 12);

    let swatch = DrawingArea::new();
    swatch.set_size_request(120, 120);
    swatch.add_css_class("swatch");
    top.append(&swatch);

    let code_col = GBox::new(Orientation::Vertical, 8);
    code_col.set_hexpand(true);

    let fmt_row = GBox::new(Orientation::Horizontal, 0);
    fmt_row.add_css_class("linked");
    fmt_row.add_css_class("mono-toggles");
    let fmt_hex = ToggleButton::with_label("HEX");
    let fmt_rgb = ToggleButton::with_label("RGB");
    let fmt_hsl = ToggleButton::with_label("HSL");
    fmt_rgb.set_group(Some(&fmt_hex));
    fmt_hsl.set_group(Some(&fmt_hex));
    fmt_row.append(&fmt_hex);
    fmt_row.append(&fmt_rgb);
    fmt_row.append(&fmt_hsl);
    code_col.append(&fmt_row);

    // The colour's text is also where a colour is typed: #FFFFFF, #fff,
    // rgb(255, 255, 255), 255 255 255, hsl(0, 0%, 100%) or a basic name, then
    // Enter. It becomes the current colour and joins History, as a pick does.
    let code_label = gtk::Entry::new();
    code_label.set_placeholder_text(Some("#FFFFFF, rgb(…), hsl(…) or white"));
    code_label.add_css_class("code-display");
    code_label.set_tooltip_text(Some(
        "Type a colour and press Enter: #FFFFFF, #fff, rgb(255, 255, 255), 255 255 255, hsl(0, 0%, 100%), or white, black, red…",
    ));
    code_col.append(&code_label);

    let copy_btn = Button::with_label("Copy");
    copy_btn.add_css_class("suggested-action");
    code_col.append(&copy_btn);

    top.append(&code_col);
    outer.append(&top);

    // pick button
    let pick_btn = Button::with_label("Pick Color");
    pick_btn.add_css_class("pill");
    pick_btn.add_css_class("suggested-action");
    pick_btn.set_height_request(44);
    outer.append(&pick_btn);

    // History has no section of its own: it lives as the compact History palette
    // in the Palettes section below (with its own Clear there). The Expander and
    // the 32-deep row list it used to have are gone.

    // palettes section (Picker view) — COMPACT now: the History palette + the
    // pinned palettes as scan-at-a-glance strips. The full editable list moved to
    // the Palettes view, so the left column is not two long lists deep.
    let pal_header = GBox::new(Orientation::Horizontal, 8);
    let pal_title = Label::new(Some("Palettes"));
    pal_title.add_css_class("section-head");
    pal_title.set_xalign(0.0);
    pal_title.set_hexpand(true);
    pal_header.append(&pal_title);
    let manage_btn = Button::with_label("Palettes view →");
    manage_btn.set_tooltip_text(Some("Manage all palettes: import, create, edit, pin"));
    pal_header.append(&manage_btn);

    let pinned_box = GBox::new(Orientation::Vertical, 4);
    let pinned_scroll = gtk::ScrolledWindow::new();
    pinned_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    pinned_scroll.set_min_content_height(120);
    pinned_scroll.set_max_content_height(360);
    pinned_scroll.set_vexpand(true);
    pinned_scroll.set_child(Some(&pinned_box));

    pal_header.set_hexpand(true);
    let pal_exp = gtk::Expander::new(None);
    pal_exp.set_label_widget(Some(&pal_header));
    pal_exp.set_child(Some(&pinned_scroll));
    outer.append(&pal_exp);

    // The Palettes VIEW — the full, editable management surface, its own page.
    let pal_view = GBox::new(Orientation::Vertical, 12);
    pal_view.set_margin_top(16);
    pal_view.set_margin_bottom(16);
    pal_view.set_margin_start(16);
    pal_view.set_margin_end(16);

    let pv_head = GBox::new(Orientation::Horizontal, 8);
    let pv_title = Label::new(Some("Palettes"));
    pv_title.add_css_class("section-head");
    pv_title.set_xalign(0.0);
    pv_title.set_hexpand(true);
    pv_head.append(&pv_title);
    let import_btn = Button::with_label("Import");
    import_btn.set_tooltip_text(Some(
        "Import a palette (.gpl / .json). Swatch names are kept.",
    ));
    pv_head.append(&import_btn);
    let save_hist_btn = Button::with_label("Save History as palette");
    save_hist_btn.set_tooltip_text(Some(
        "Snapshot the current History palette as a named, permanent palette",
    ));
    pv_head.append(&save_hist_btn);
    let new_pal_btn = Button::with_label("New palette");
    new_pal_btn.add_css_class("suggested-action");
    pv_head.append(&new_pal_btn);
    pal_view.append(&pv_head);

    let pv_hint = Label::new(Some(
        "The pin marks a palette to ride along on the Edit page (up to 3 beside History). Using a palette's colour pins it too.",
    ));
    pv_hint.add_css_class("dim-label");
    pv_hint.set_wrap(true);
    pv_hint.set_xalign(0.0);
    pal_view.append(&pv_hint);

    let pal_scroll = gtk::ScrolledWindow::new();
    pal_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    pal_scroll.set_vexpand(true);
    let palettes_list = ListBox::new();
    palettes_list.set_selection_mode(gtk::SelectionMode::None);
    palettes_list.add_css_class("boxed-list");
    pal_scroll.set_child(Some(&palettes_list));
    pal_view.append(&pal_scroll);

    // Two columns. A 400x400 image area stacked under the controls turned the
    // window into a ~1100px-tall strip; side by side, the controls keep their
    // natural width and the image takes everything left over — and grows with
    // the window instead of pushing it taller.
    //
    // The left column scrolls on its own so a long palette list cannot force
    // the window's height either.
    let left_scroll = gtk::ScrolledWindow::new();
    left_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    left_scroll.set_child(Some(&outer));
    left_scroll.set_size_request(380, -1);
    left_scroll.set_hexpand(false);
    left_scroll.set_vexpand(true);

    // `shared` does not exist until the widget tree is done, so the image
    // section is filled in below; this is its slot.
    let image_slot = GBox::new(Orientation::Vertical, 0);
    image_slot.set_hexpand(true);
    image_slot.set_vexpand(true);

    // The image column scrolls too, for the same reason: an open Batch
    // section (survey, sample, contact sheet, results) is taller than a
    // laptop screen, and without this it pushes the window off the bottom.
    // A ScrolledWindow gives its child at least the viewport, so with Batch
    // closed the canvas still expands to fill the window as before.
    let image_scroll = gtk::ScrolledWindow::new();
    image_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    image_scroll.set_child(Some(&image_slot));
    // Open at the column's natural height, as the window did before it
    // scrolled; only growth past that (Batch opening) scrolls.
    image_scroll.set_propagate_natural_height(true);
    image_scroll.set_hexpand(true);
    image_scroll.set_vexpand(true);

    let columns = GBox::new(Orientation::Horizontal, 12);
    columns.set_margin_top(12);
    columns.set_margin_bottom(12);
    columns.set_margin_start(12);
    columns.set_margin_end(12);
    let left_box = GBox::new(Orientation::Horizontal, 12);
    left_box.append(&left_scroll);
    left_box.append(&Separator::new(Orientation::Vertical));
    let left_rev = gtk::Revealer::new();
    left_rev.set_transition_type(gtk::RevealerTransitionType::SlideRight);
    left_rev.set_child(Some(&left_box));
    left_rev.set_reveal_child(true);
    columns.append(&left_rev);
    columns.append(&image_scroll);

    // The Batch page's slot, filled once the image view (which builds it) exists.
    let batch_slot = GBox::new(Orientation::Vertical, 0);
    batch_slot.set_hexpand(true);
    batch_slot.set_vexpand(true);

    // Two pages behind the header switch: the picker, and the full palettes view.
    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_named(&columns, Some("picker"));
    stack.add_named(&batch_slot, Some("batch"));
    stack.add_named(&pal_view, Some("palettes"));
    window.set_child(Some(&stack));
    view_help.connect_toggled(clone!(
        #[weak]
        stack,
        move |b| {
            if b.is_active() {
                stack.set_visible_child_name("help");
            }
        }
    ));

    view_pick.connect_toggled(clone!(
        #[weak]
        stack,
        move |b| {
            if b.is_active() {
                stack.set_visible_child_name("picker");
            }
        }
    ));
    view_batch.connect_toggled(clone!(
        #[weak]
        stack,
        move |b| {
            if b.is_active() {
                stack.set_visible_child_name("batch");
            }
        }
    ));
    view_pal.connect_toggled(clone!(
        #[weak]
        stack,
        move |b| {
            if b.is_active() {
                stack.set_visible_child_name("palettes");
            }
        }
    ));
    // The side toggles belong to the Picker page; elsewhere they would
    // toggle something you cannot see.
    view_pick
        .bind_property("active", &colours_btn, "visible")
        .sync_create()
        .build();
    view_pick
        .bind_property("active", &rail_btn, "visible")
        .sync_create()
        .build();
    // "Palettes view →" on the Picker just flips the same switch, so there is one
    // source of truth for which page is showing.
    manage_btn.connect_clicked(clone!(
        #[weak]
        view_pal,
        move |_| view_pal.set_active(true)
    ));

    // load and wire state
    let data = load_data();
    let initial = data.history.first().copied();
    let state = State {
        data,
        current: initial,
        swatch: swatch.clone(),
        code_label: code_label.clone(),
        fmt_hex: fmt_hex.clone(),
        fmt_rgb: fmt_rgb.clone(),
        fmt_hsl: fmt_hsl.clone(),
        palettes_list: palettes_list.clone(),
        pinned_box: pinned_box.clone(),
    };
    let shared: SharedState = Rc::new(RefCell::new(state));

    // First run: write the samples, once. Guarded by `seeded`, not by "are the
    // files there" — so deleting one keeps it deleted, which is the whole point.
    // Tips off means no seeding either: someone who has turned the tour off has
    // not asked for demo files.
    {
        let mut s = shared.borrow_mut();
        if s.data.tips && !s.data.seeded {
            match write_samples() {
                Ok(_) => {
                    s.data.seeded = true;
                    let _ = save_data(&s.data);
                }
                // A read-only data dir must not stop the app opening.
                Err(e) => eprintln!("n.cover: could not write samples: {e}"),
            }
        }
    }

    // Help is the fourth page. `tips` now means "open on it at launch".
    stack.add_named(&build_help(&window, &shared, &view_pick), Some("help"));
    if shared.borrow().data.tips {
        view_help.set_active(true);
    }

    // Palettes collapse state, restored and persisted. (History no longer has a
    // section, so its old `open_history` flag is simply unused now.)
    pal_exp.set_expanded(shared.borrow().data.open_palettes);
    pal_exp.connect_expanded_notify(clone!(
        #[strong]
        shared,
        move |e| {
            let mut s = shared.borrow_mut();
            if s.data.open_palettes != e.is_expanded() {
                s.data.open_palettes = e.is_expanded();
                let _ = save_data(&s.data);
            }
        }
    ));


    let iv = build_image_view(&window, &shared);
    image_slot.append(&iv.editor);
    batch_slot.append(&iv.batch);
    *iv.to_picker.borrow_mut() = Some(Rc::new(clone!(
        #[weak]
        view_pick,
        move || view_pick.set_active(true)
    )));

    // Side columns: restored, bound to their toggles, persisted.
    for (btn, rev, which) in [(&colours_btn, &left_rev, 0), (&rail_btn, &iv.rail, 1)] {
        btn.bind_property("active", rev, "reveal-child").sync_create().build();
        let on = {
            let d = &shared.borrow().data;
            if which == 0 { d.show_colours } else { d.show_rail }
        };
        btn.set_active(on);
        btn.connect_toggled(clone!(
            #[strong]
            shared,
            move |b| {
                let mut s = shared.borrow_mut();
                let slot = if which == 0 { &mut s.data.show_colours } else { &mut s.data.show_rail };
                if *slot != b.is_active() {
                    *slot = b.is_active();
                    let _ = save_data(&s.data);
                }
            }
        ));
    }

    // swatch draw
    {
        let shared = shared.clone();
        swatch.set_draw_func(move |_, cr, w, h| {
            let s = shared.borrow();
            let (r, g, b) = match s.current {
                Some(c) => (c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0),
                None => (0.93, 0.93, 0.93),
            };
            cr.set_source_rgb(r, g, b);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            let _ = cr.fill();
            // border
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.15);
            cr.set_line_width(1.0);
            cr.rectangle(0.5, 0.5, w as f64 - 1.0, h as f64 - 1.0);
            let _ = cr.stroke();
        });
    }

    // initial UI sync
    {
        let s = shared.borrow();
        refresh_format_toggles(&s);
        refresh_code(&s);
        refresh_history_ui(&s, &window, &shared);
        refresh_palettes_all(&s, &window, &shared);
    }

    // typed colour: Enter sets it, as a pick would
    {
        let shared = shared.clone();
        let window_ref = window.clone();
        code_label.connect_activate(move |e| {
            let Some(c) = parse_color(&e.text()) else {
                e.add_css_class("error");
                return;
            };
            {
                let mut s = shared.borrow_mut();
                s.current = Some(c);
                s.data.history.retain(|x| *x != c);
                s.data.history.insert(0, c);
                s.data.history.truncate(HISTORY_LIMIT);
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_swatch(&s);
            refresh_code(&s);
            refresh_history_ui(&s, &window_ref, &shared);
        });
        // A half-typed colour turns red on Enter; typing again clears it.
        code_label.connect_changed(|e| e.remove_css_class("error"));
    }

    // pick
    {
        let shared = shared.clone();
        let window_ref = window.clone();
        pick_btn.connect_clicked(move |_| {
            let shared_inner = shared.clone();
            let window_inner = window_ref.clone();
            // hide window so the picker overlay isn't obscured by us
            window_ref.set_visible(false);
            pick_color(&window_ref, move |c| {
                {
                    let mut s = shared_inner.borrow_mut();
                    s.current = Some(c);
                    s.data.history.retain(|x| *x != c);
                    s.data.history.insert(0, c);
                    s.data.history.truncate(HISTORY_LIMIT);
                    let _ = save_data(&s.data);
                }
                let s = shared_inner.borrow();
                refresh_swatch(&s);
                refresh_code(&s);
                refresh_history_ui(&s, &window_inner, &shared_inner);
                window_inner.set_visible(true);
                window_inner.present();
            });
        });
    }

    // format toggles
    let connect_fmt = |btn: &ToggleButton, fmt: Format, shared: &SharedState| {
        let shared = shared.clone();
        btn.connect_toggled(move |b| {
            if !b.is_active() {
                return;
            }
            {
                let mut s = shared.borrow_mut();
                if s.data.format == fmt {
                    return;
                }
                s.data.format = fmt;
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_code(&s);
            // history rows display in current format too
            drop(s);
            let s = shared.borrow();
            // can't pass window cheaply here; rebuild via stored ref isn't worth it.
            // We just queue a redraw on existing rows by rebuilding.
            // To avoid plumbing window in, fire a synthetic signal: use widget root.
            if let Some(root) = s.pinned_box.root() {
                if let Some(win) = root.downcast_ref::<ApplicationWindow>() {
                    refresh_history_ui(&s, win, &shared);
                    refresh_palettes_ui(&s, win, &shared);
                }
            }
        });
    };
    connect_fmt(&fmt_hex, Format::Hex, &shared);
    connect_fmt(&fmt_rgb, Format::Rgb, &shared);
    connect_fmt(&fmt_hsl, Format::Hsl, &shared);

    // copy button
    {
        let shared = shared.clone();
        let window = window.clone();
        copy_btn.connect_clicked(move |_| {
            let s = shared.borrow();
            if let Some(c) = s.current {
                copy_to_clipboard(&window, &c.format(s.data.format));
            }
        });
    }

    // (Clear history now lives on the History palette strip in the Palettes
    // section — see refresh_pinned_ui.)

    // import palette
    {
        let shared = shared.clone();
        let window = window.clone();
        import_btn.connect_clicked(move |_| {
            import_palette(&window, &shared);
        });
    }

    // new palette
    {
        let shared = shared.clone();
        let window = window.clone();
        new_pal_btn.connect_clicked(move |_| {
            let dlg = gtk::Window::builder()
                .transient_for(&window)
                .modal(true)
                .title("New palette")
                .default_width(320)
                .build();
            let vbox = GBox::new(Orientation::Vertical, 12);
            vbox.set_margin_top(16);
            vbox.set_margin_bottom(16);
            vbox.set_margin_start(16);
            vbox.set_margin_end(16);
            let entry = Entry::new();
            entry.set_placeholder_text(Some("Palette name"));
            vbox.append(&entry);
            let btnrow = GBox::new(Orientation::Horizontal, 8);
            btnrow.set_halign(gtk::Align::End);
            let cancel = Button::with_label("Cancel");
            let create = Button::with_label("Create");
            create.add_css_class("suggested-action");
            btnrow.append(&cancel);
            btnrow.append(&create);
            vbox.append(&btnrow);
            dlg.set_child(Some(&vbox));
            cancel.connect_clicked(clone!(
                #[weak]
                dlg,
                move |_| dlg.close()
            ));
            create.connect_clicked(clone!(
                #[strong]
                shared,
                #[weak]
                window,
                #[weak]
                entry,
                #[weak]
                dlg,
                move |_| {
                    let name = entry.text().to_string();
                    {
                        let mut s = shared.borrow_mut();
                        s.data.palettes.push(Palette {
                            name,
                            colors: Vec::new(),
                        });
                        let _ = save_data(&s.data);
                    }
                    let s = shared.borrow();
                    refresh_palettes_all(&s, &window, &shared);
                    dlg.close();
                }
            ));
            entry.connect_activate(clone!(
                #[weak]
                create,
                move |_| create.emit_clicked()
            ));
            dlg.present();
        });
    }

    // Save History as a permanent palette. The History palette is derived and
    // rolls over as you pick; this freezes the current one under a name so it
    // stops being a moving target.
    {
        let shared = shared.clone();
        let window = window.clone();
        save_hist_btn.connect_clicked(move |_| {
            let colors: Vec<Rgb> = {
                let s = shared.borrow();
                s.data.history.iter().take(HISTORY_PALETTE).copied().collect()
            };
            if colors.is_empty() {
                show_error(&window, "History is empty — nothing to save yet.");
                return;
            }
            {
                let mut s = shared.borrow_mut();
                // A stable, non-colliding default name; the row is renameable-by
                // -export like any other, and you can edit it after.
                let base = "History";
                let taken: std::collections::HashSet<String> =
                    s.data.palettes.iter().map(|p| p.name.clone()).collect();
                let mut name = base.to_string();
                let mut n = 2;
                while taken.contains(&name) {
                    name = format!("{base} ({n})");
                    n += 1;
                }
                s.data.palettes.push(Palette {
                    name,
                    colors: colors.into_iter().map(Swatch::new).collect(),
                });
                let _ = save_data(&s.data);
            }
            let s = shared.borrow();
            refresh_palettes_all(&s, &window, &shared);
        });
    }

    // CSS
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".code-display { font-family: monospace; font-size: 18px; padding: 4px 8px; }
         .swatch { border-radius: 8px; }",
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    window.present();
}

fn main() -> glib::ExitCode {
    let app = Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| install_css());
    app.connect_activate(build_ui);
    app.run()
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn fit_centres_and_preserves_aspect() {
        // A wide image in a square box: letterboxed, centred vertically.
        let (ox, oy, scale) = fitted(200.0, 100.0, 400.0, 400.0);
        assert_eq!(scale, 2.0);
        assert_eq!(ox, 0.0);
        assert_eq!(oy, 100.0); // (400 - 200) / 2
    }

    #[test]
    fn fit_never_magnifies_past_8x() {
        // A 1px image must not blow up to fill a huge window.
        let (_, _, scale) = fitted(1.0, 1.0, 4000.0, 4000.0);
        assert_eq!(scale, 8.0);
    }

    #[test]
    fn fit_and_hit_test_agree() {
        // The draw and the click MUST use the same mapping, or you pick a
        // different pixel from the one under the cursor. Round-trip the CENTRE
        // of a pixel — a pixel *boundary* is genuinely ambiguous (and, with
        // floating point, lands either side of it), so asserting on one would be
        // testing the arithmetic's rounding rather than the mapping.
        let (pw, ph, ww, wh) = (300.0, 200.0, 400.0, 400.0);
        let (ox, oy, scale) = fitted(pw, ph, ww, wh);
        for (tx, ty) in [(0.0, 0.0), (150.0, 100.0), (299.0, 199.0)] {
            // widget coords of the centre of image pixel (tx, ty)
            let px = ox + (tx + 0.5) * scale;
            let py = oy + (ty + 0.5) * scale;
            let ix = ((px - ox) / scale).floor();
            let iy = ((py - oy) / scale).floor();
            assert_eq!((ix, iy), (tx, ty), "pixel ({tx},{ty}) did not round-trip");
        }
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn pin_to_front_is_recency_deduped_and_capped() {
        let mut d = AppData::default();
        for n in ["a", "b", "c"] {
            pin_to_front(&mut d, n);
        }
        assert_eq!(d.pinned, vec!["c", "b", "a"], "newest first");
        // Re-using an existing one moves it to the front, does not duplicate.
        pin_to_front(&mut d, "a");
        assert_eq!(d.pinned, vec!["a", "c", "b"]);
        // A fourth drops the oldest — the Picker view holds a few, not a library.
        pin_to_front(&mut d, "d");
        assert_eq!(d.pinned, vec!["d", "a", "c"]);
        assert!(d.pinned.len() <= PINNED_MAX);
    }

    #[test]
    fn toggle_pin_adds_then_removes() {
        let mut d = AppData::default();
        assert!(toggle_pin(&mut d, "x"), "first toggle pins");
        assert!(is_pinned(&d, "x"));
        assert!(!toggle_pin(&mut d, "x"), "second toggle unpins");
        assert!(!is_pinned(&d, "x"));
        assert!(d.pinned.is_empty());
    }
}

