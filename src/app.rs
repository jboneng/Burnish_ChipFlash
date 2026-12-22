//! The main window.

use crate::ch341::{self, I2cSpeed, Presence, UsbAccess};
use crate::chipdb::{self, ChipDb, Family};
use crate::hexview::{HexView, Theme};
use crate::icons::{self, Icon};
use crate::ops::{self, Job, Msg, Outcome, WriteSteps};
use crate::platform::{self, Settings};
use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Instant;

const ACCENT: Color32 = Color32::from_rgb(56, 189, 248);
const GOOD: Color32 = Color32::from_rgb(74, 222, 128);
const WARN: Color32 = Color32::from_rgb(250, 204, 21);
const BAD: Color32 = Color32::from_rgb(248, 113, 113);

#[derive(Clone, Copy, PartialEq)]
enum LogKind {
    Info,
    Good,
    Warn,
    Error,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Memory,
    Map,
    Strings,
    Secrets,
    Pixels,
    Compare,
    Notes,
    Bus,
    Serial,
    Notebook,
    Wiring,
}

/// Which line ending the Serial tab adds to what you send.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Newline {
    Lf,
    Cr,
    CrLf,
    None,
}

impl Newline {
    fn label(self) -> &'static str {
        match self {
            Newline::Lf => "add LF (\\n)",
            Newline::Cr => "add CR (\\r)",
            Newline::CrLf => "add CR LF",
            Newline::None => "add nothing",
        }
    }
    fn bytes(self) -> &'static str {
        match self {
            Newline::Lf => "\n",
            Newline::Cr => "\r",
            Newline::CrLf => "\r\n",
            Newline::None => "",
        }
    }
}

/// State of the Serial (UART) tab.
struct SerialState {
    ports: Vec<String>,
    selected: String,
    baud: u32,
    newline: Newline,
    input: String,
    log: String,
    port: Option<crate::serial::Port>,
    /// The memory-dump rows seen in what the port sent, gathered as they arrive.
    dump: crate::serial::Collector,
    /// The line being received, until its end arrives.
    line: String,
    order: crate::serial::WordOrder,
}

impl Default for SerialState {
    fn default() -> SerialState {
        SerialState { ports: crate::serial::ports(), selected: String::new(), baud: crate::serial::BAUDS[0], newline: Newline::Lf, input: String::new(), log: String::new(), port: None, dump: Default::default(), line: String::new(), order: crate::serial::WordOrder::Auto }
    }
}

/// The dump the buffer is compared with.
struct CompareState {
    name: String,
    data: Vec<u8>,
    /// The differences, with the buffer fingerprint and length they were worked out for.
    diff: Option<(u64, usize, crate::compare::Diff)>,
    selected: Option<usize>,
    scroll_to: Option<usize>,
    /// Rows of the side-by-side view, for a number of bytes per row: the rows
    /// that hold a difference, with one row of context either side.
    rows: Option<(usize, Vec<usize>)>,
}

/// The checksum helper: a range, its checksums and where they are stored.
#[derive(Default)]
struct ChecksumState {
    from: String,
    to: String,
    /// The range the values and hits below belong to, end exclusive.
    range: Option<(usize, usize)>,
    values: Vec<(crate::checksum::Algo, u32)>,
    hits: Vec<crate::checksum::Hit>,
}

/// The open board notebook.
struct NotebookState {
    book: crate::notebook::Notebook,
    files: Vec<crate::notebook::Entry>,
    /// Save every chip read into the notebook's folder.
    save_reads: bool,
}

/// Colour that marks bytes differing from the compared dump.
const DIFF: Color32 = Color32::from_rgb(245, 158, 11);

/// The Pixels tab: which bytes are shown as a picture, and how.
struct PixelView {
    start: usize,
    start_text: String,
    width: usize,
    format: crate::pixels::Format,
    zoom: usize,
    /// Where the list of colours for the palette formats starts, in hex, and how each colour is stored.
    palette_text: String,
    palette_format: crate::pixels::Format,
    /// The picture on screen, what it was drawn from, and its number of rows.
    shown: Option<(PixelKey, egui::TextureHandle, usize)>,
}

/// What a picture in the Pixels tab was drawn from: buffer, start, width, format and palette.
type PixelKey = (u64, usize, usize, crate::pixels::Format, Option<usize>, crate::pixels::Format);

/// The Transform dialog: a range, the steps to apply to it, and the outcome.
#[derive(Default)]
struct TransformState {
    from: String,
    to: String,
    steps: String,
    /// What the result was made from, and the result.
    result: Option<Result<(String, Vec<u8>), String>>,
}

/// Most rows drawn at once in the Pixels tab.
const PIXEL_ROWS: usize = 1024;

/// The text found in the buffer, and the filter applied to it.
struct StringsState {
    fingerprint: u64,
    min_chars: usize,
    found: Vec<crate::strings::Found>,
    /// Indices into `found` that pass the filter described by `shown_for`.
    shown: Vec<u32>,
    shown_for: (String, bool, bool),
}

/// The Secrets tab: the keys, credentials and crypto constants found in the
/// buffer, with the fingerprint of the data they were found in.
struct SecretsState {
    fingerprint: u64,
    finds: Vec<crate::secrets::Find>,
    /// The search reached its limit and left out later text finds.
    capped: bool,
}

/// Something to do with a region of the firmware map, chosen in the Map tab.
enum MapAction {
    Jump(usize),
    Save(usize),
    Unpack(usize),
    Replace(usize),
    Checksum(usize),
    Note(usize),
    Rows(usize),
    Files(usize),
    /// Save a partition: which list, and which row of it.
    SavePartition(usize, usize),
}

/// Bytes waiting for the user to choose where to save them.
struct PendingSave {
    data: Vec<u8>,
    name: String,
    /// What the bytes are, for the log.
    what: String,
}

/// State of the bus console tab.
#[derive(Default)]
struct Console {
    input: String,
    lines: Vec<crate::bus::Line>,
    /// Commands that were run, oldest first.
    history: Vec<String>,
    /// Position in `history` while stepping through it with the arrow keys.
    recall: Option<usize>,
    /// Bytes of the most recent reply, for "Reply to buffer".
    reply: Option<Vec<u8>>,
    /// The typed command now running, shown in the transcript if it could not be sent at all.
    sending: Option<String>,
    focus: bool,
}

/// The firmware map of the buffer, with the fingerprint of the data it was made from.
struct MapState {
    fingerprint: u64,
    map: crate::fwmap::Map,
}

/// A cheap fingerprint of the buffer: its length and a spread of sampled
/// bytes. It notices a new or largely changed buffer, not a single edited byte.
/// One fixed-width column of a hand-laid row.
fn cell(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(egui::vec2(width, height), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(width);
        add(ui);
    });
}

fn buffer_fingerprint(data: &[u8]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64 ^ data.len() as u64;
    let step = (data.len() / 4096).max(1);
    for b in data.iter().step_by(step) {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Colour stops of the entropy scale, from 0 to 8 bits per byte: one blue
/// hue that stands out more from the background as entropy rises.
fn entropy_stops(dark: bool) -> [Color32; 5] {
    let light_to_dark = [Color32::from_rgb(0xCC, 0xE3, 0xFD), Color32::from_rgb(0x84, 0xB9, 0xF3), Color32::from_rgb(0x33, 0x8C, 0xED), Color32::from_rgb(0x1B, 0x64, 0xBE), Color32::from_rgb(0x0E, 0x3D, 0x7E)];
    if dark {
        let mut s = light_to_dark;
        s.reverse();
        s
    } else {
        light_to_dark
    }
}

fn entropy_color(entropy: f32, dark: bool) -> Color32 {
    let stops = entropy_stops(dark);
    let t = (entropy / 8.0).clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (t as usize).min(stops.len() - 2);
    let f = t - i as f32;
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * f).round() as u8;
    let (a, b) = (stops[i], stops[i + 1]);
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Neutral colour for parts of the dump that hold no data.
fn empty_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x38, 0x38, 0x38)
    } else {
        Color32::from_rgb(0xDD, 0xDD, 0xDD)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum JobKind {
    Detect,
    Read,
    Write,
    Erase,
    Blank,
    Verify,
    Status,
    Unprotect,
    WriteChanged,
    Bus,
}

impl JobKind {
    fn label(self) -> &'static str {
        match self {
            JobKind::Detect => "Detect",
            JobKind::Read => "Read",
            JobKind::Write => "Write",
            JobKind::Erase => "Erase",
            JobKind::Blank => "Blank check",
            JobKind::Verify => "Verify",
            JobKind::Status => "Status register",
            JobKind::Unprotect => "Unprotect",
            JobKind::WriteChanged => "Write changes",
            JobKind::Bus => "Bus command",
        }
    }
}

struct Running {
    kind: JobKind,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq)]
enum FileAction {
    Open,
    Save,
    ChipList,
    ScriptOpen,
    ScriptSave,
    /// Save the bytes held in `pending_save`.
    SaveBytes,
    /// Choose the folder that everything in the firmware map is written to.
    ExtractFolder,
    /// Choose the dump to compare the buffer with.
    CompareOpen,
    /// Choose the file that replaces the map item in `replace_target`.
    ReplaceRegion,
    /// Choose the file whose bytes go into the buffer at `place_target`.
    PlaceFile,
    /// Choose the folder of a board notebook.
    NotebookFolder,
}

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    Write,
    WriteChanged,
    Erase,
    Unprotect,
}

#[derive(Default)]
struct SearchState {
    open: bool,
    query: String,
    results: Vec<usize>,
    selected: Option<usize>,
    only_supported: bool,
    title: Option<String>,
    focus: bool,
}

#[derive(Default)]
struct Dialogs {
    goto: Option<String>,
    find: Option<(String, bool)>,
    fill: Option<(String, String, String)>,
    /// The address, as typed, at which a file is about to be put.
    place: Option<String>,
    sreg: Option<Vec<u8>>,
    about: bool,
    driver: bool,
    crc: Option<String>,
    checksum: Option<ChecksumState>,
    on_board: bool,
    transform: Option<TransformState>,
    /// The offset table whose rows are shown, by its offset.
    table: Option<usize>,
    /// The archive whose files are shown.
    archive: Option<ArchiveView>,
}

/// The Archive window: the files inside one archive or file system.
struct ArchiveView {
    offset: usize,
    /// "archive" or "file system".
    noun: &'static str,
    /// A file's contents are a plain range of the buffer.
    plain: bool,
    /// The fingerprint of the buffer the list was read from.
    fingerprint: u64,
    /// What stopped the list early, for a cut-off or damaged archive.
    problem: Option<String>,
    entries: Vec<crate::archive::Entry>,
    filter: String,
}

pub struct ScreenshotPlan {
    pub path: PathBuf,
    pub frames: u32,
    pub done: Arc<AtomicBool>,
    pub requested: bool,
}

pub struct App {
    db: ChipDb,
    chip: Option<usize>,
    buffer: Vec<u8>,
    file_name: Option<PathBuf>,
    hex: HexView,
    settings: Settings,
    log: Vec<(LogKind, String)>,
    job: Option<Running>,
    progress: Option<(f32, String)>,
    programmer: Presence,
    last_probe: Option<Instant>,
    tab: Tab,
    fwmap: Option<MapState>,
    console: Console,
    serial: SerialState,
    strings: Option<StringsState>,
    strings_query: String,
    strings_min: usize,
    strings_words_only: bool,
    strings_varied_only: bool,
    secrets: Option<SecretsState>,
    /// The kind of find the Secrets tab shows, or all kinds.
    secrets_kind: Option<crate::secrets::Kind>,
    pixels: PixelView,
    pending_save: Option<PendingSave>,
    compare: Option<CompareState>,
    notes: Vec<crate::notes::Note>,
    notebook: Option<NotebookState>,
    /// The map item a chosen file will replace: offset, room and what it is.
    replace_target: Option<(usize, usize, String)>,
    /// Where the file being chosen is put in the buffer.
    place_target: Option<usize>,
    /// The last register dump of each I2C device, to show what changed.
    registers: std::collections::HashMap<u8, Vec<u8>>,
    search: SearchState,
    dialogs: Dialogs,
    pending_file: Option<(FileAction, Receiver<platform::DialogResult>)>,
    confirm: Option<Confirm>,
    i2c_pins: u8,
    detected_id: Option<String>,
    screenshot: Option<ScreenshotPlan>,
    frame_count: u32,
    theme_applied: Option<bool>,
}

impl App {
    pub fn new(screenshot: Option<ScreenshotPlan>, open_file: Option<PathBuf>, tab: Option<String>, pixels: Option<String>, compare: Option<PathBuf>) -> App {
        let settings = Settings::load();
        let mut log = Vec::new();
        let (db, note) = load_chip_db(&settings);
        log.push((LogKind::Info, note));
        let mut app = App {
            db,
            chip: None,
            buffer: Vec::new(),
            file_name: None,
            hex: HexView::default(),
            settings,
            log,
            job: None,
            progress: None,
            programmer: Presence::Absent,
            last_probe: None,
            tab: Tab::Memory,
            fwmap: None,
            console: Console { focus: true, ..Console::default() },
            serial: SerialState::default(),
            strings: None,
            strings_query: String::new(),
            strings_min: 6,
            strings_words_only: true,
            strings_varied_only: true,
            secrets: None,
            secrets_kind: None,
            pixels: PixelView { start: 0, start_text: "000000".into(), width: 256, format: crate::pixels::Format::Rgb565Le, zoom: 1, palette_text: String::new(), palette_format: crate::pixels::Format::Rgb565Le, shown: None },
            pending_save: None,
            compare: None,
            notes: Vec::new(),
            notebook: None,
            replace_target: None,
            place_target: None,
            registers: std::collections::HashMap::new(),
            search: SearchState::default(),
            dialogs: Dialogs::default(),
            pending_file: None,
            confirm: None,
            i2c_pins: 0,
            detected_id: None,
            screenshot,
            frame_count: 0,
            theme_applied: None,
        };
        if app.settings.load_last_chip {
            if let Some(name) = app.settings.last_chip.clone() {
                if let Some(i) = app.db.chips.iter().position(|c| c.name == name) {
                    app.select_chip(i);
                }
            }
        }
        if let Some(dir) = app.settings.notebook.clone() {
            if dir.is_dir() {
                app.open_notebook(&dir, false);
            }
        }
        if let Some(path) = open_file {
            app.open_file(path);
        }
        // `--compare <file>` opens a second dump next to the first
        if let Some(path) = compare {
            match crate::fileio::load(&path) {
                Ok(data) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    app.compare = Some(CompareState { name, data, diff: None, selected: None, scroll_to: None, rows: None });
                    app.tab = Tab::Compare;
                }
                Err(e) => app.log(LogKind::Error, e),
            }
        }
        match tab.as_deref() {
            Some("checksums") if !app.buffer.is_empty() => {
                let (a, b) = app.notes.first().map(|n| (n.offset, n.offset + n.len)).unwrap_or((0, app.buffer.len().min(4096)));
                app.open_checksums((a, b.min(app.buffer.len())));
            }
            Some(t) if t.starts_with("transform") && !app.buffer.is_empty() => {
                app.open_transform();
                if let (Some(state), Some((_, steps))) = (&mut app.dialogs.transform, t.split_once('=')) {
                    state.steps = steps.replace(';', "\n");
                    app.run_transform();
                }
            }
            Some("table") => {
                app.tab = Tab::Map;
                app.fwmap = Some(MapState { fingerprint: buffer_fingerprint(&app.buffer), map: crate::fwmap::analyse(&app.buffer) });
                app.dialogs.table = app.fwmap.as_ref().and_then(|m| m.map.tables.first()).map(|t| t.offset);
            }
            Some("archive") if !app.buffer.is_empty() => {
                app.tab = Tab::Map;
                app.fwmap = Some(MapState { fingerprint: buffer_fingerprint(&app.buffer), map: crate::fwmap::analyse(&app.buffer) });
                if let Some(index) = app.fwmap.as_ref().and_then(|m| m.map.regions.iter().position(|r| matches!(r.kind, "cpio archive" | "tar archive" | "SquashFS file system" | "JFFS2 file system"))) {
                    app.open_archive(index);
                }
            }
            Some("memory") => app.tab = Tab::Memory,
            Some("compare") => app.tab = Tab::Compare,
            Some("notes") => app.tab = Tab::Notes,
            Some("notebook") => app.tab = Tab::Notebook,
            Some("map") => app.tab = Tab::Map,
            Some("bus") => app.tab = Tab::Bus,
            Some("serial") => app.tab = Tab::Serial,
            Some("strings") => app.tab = Tab::Strings,
            Some("secrets") => app.tab = Tab::Secrets,
            Some("pixels") => app.tab = Tab::Pixels,
            Some("wiring") => app.tab = Tab::Wiring,
            _ => {}
        }
        // `--pixels start:width:format:palette:palette format`, with the start and the palette's address in hex
        if let Some(spec) = pixels {
            let mut parts = spec.split(':');
            if let Some(start) = parts.next().and_then(|s| usize::from_str_radix(s, 16).ok()) {
                app.set_pixel_start(start);
            }
            if let Some(width) = parts.next().and_then(|s| s.parse().ok()) {
                app.pixels.width = usize::clamp(width, 1, 4096);
            }
            if let Some(format) = parts.next().and_then(|s| crate::pixels::Format::ALL.into_iter().find(|f| f.key() == s)) {
                app.pixels.format = format;
            }
            if let Some(palette) = parts.next() {
                app.pixels.palette_text = palette.to_string();
            }
            if let Some(format) = parts.next().and_then(|s| crate::pixels::Format::COLOURS.into_iter().find(|f| f.key() == s)) {
                app.pixels.palette_format = format;
            }
        }
        app
    }

    fn set_pixel_start(&mut self, start: usize) {
        self.pixels.start = start.min(self.buffer.len().saturating_sub(1));
        self.pixels.start_text = format!("{:06X}", self.pixels.start);
    }

    /// The Pixels tab: part of the buffer drawn as a picture.
    fn pixel_view(&mut self, ui: &mut egui::Ui) {
        use crate::pixels::{guess_width, render_with, Format};
        if self.buffer.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new("Nothing to draw yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Read a chip or open a file, then view any part of it as a picture to find images stored without a file format.");
            });
            return;
        }
        let len = self.buffer.len();
        let (mut save, mut guess, mut jump) = (false, false, None);
        ui.horizontal_wrapped(|ui| {
            ui.label("Start:");
            let edit = ui.add(egui::TextEdit::singleline(&mut self.pixels.start_text).font(egui::TextStyle::Monospace).desired_width(70.0)).on_hover_text("Address of the first pixel, in hex.");
            if edit.changed() {
                if let Ok(v) = usize::from_str_radix(self.pixels.start_text.trim(), 16) {
                    self.pixels.start = v.min(len - 1);
                }
            }
            if ui.button("From cursor").on_hover_text("Start at the address selected in the Memory tab.").clicked() {
                jump = Some(self.hex.cursor);
            }
            ui.add_space(8.0);
            ui.label("Width:");
            ui.add(egui::DragValue::new(&mut self.pixels.width).range(1..=4096).speed(0.25)).on_hover_text("Pixels per row. Drag, or double-click to type. A wrong width shows as slanted or torn stripes.");
            if ui.button("Guess width").on_hover_text("Find the width at which each row most resembles the one above it.").clicked() {
                guess = true;
            }
            ui.add_space(8.0);
            egui::ComboBox::from_id_salt("pixel_format").width(250.0).selected_text(self.pixels.format.label()).show_ui(ui, |ui| {
                for f in Format::ALL {
                    ui.selectable_value(&mut self.pixels.format, f, f.label());
                }
            });
            if self.pixels.format.palette_size().is_some() {
                ui.label("Palette at:");
                ui.add(egui::TextEdit::singleline(&mut self.pixels.palette_text).font(egui::TextStyle::Monospace).desired_width(70.0))
                    .on_hover_text("Address of the list of colours, in hex. Left empty, the picture is drawn in shades of grey.");
                egui::ComboBox::from_id_salt("palette_format").width(250.0).selected_text(self.pixels.palette_format.label()).show_ui(ui, |ui| {
                    for f in Format::COLOURS {
                        ui.selectable_value(&mut self.pixels.palette_format, f, f.label());
                    }
                });
            }
            egui::ComboBox::from_id_salt("pixel_zoom").width(50.0).selected_text(format!("{}x", self.pixels.zoom)).show_ui(ui, |ui| {
                for z in [1usize, 2, 4, 8] {
                    ui.selectable_value(&mut self.pixels.zoom, z, format!("{z}x"));
                }
            });
        });
        if let Some(start) = jump {
            self.set_pixel_start(start);
        }
        let (start, format) = (self.pixels.start.min(len - 1), self.pixels.format);
        if guess {
            match guess_width(&self.buffer[start..], format) {
                Some(w) => {
                    self.pixels.width = w;
                    self.log(LogKind::Good, format!("Rows of {w} pixels fit the data at {start:06X} best."));
                }
                None => self.log(LogKind::Info, format!("No width stands out for the data at {start:06X} in this format. It may not be a plain picture, or the format may be another.")),
            }
        }
        let width = self.pixels.width.max(1);
        let row = format.row_bytes(width);
        let palette_at = format.palette_size().and_then(|_| usize::from_str_radix(self.pixels.palette_text.trim(), 16).ok()).filter(|&at| at < len);
        let palette = palette_at.and_then(|at| crate::pixels::palette(&self.buffer[at..], self.pixels.palette_format, format.palette_size().unwrap_or(0)));
        let key: PixelKey = (buffer_fingerprint(&self.buffer), start, width, format, palette_at, self.pixels.palette_format);
        if !self.pixels.shown.as_ref().is_some_and(|s| s.0 == key) {
            let (rgba, rows) = render_with(&self.buffer[start..], width, PIXEL_ROWS, format, palette.as_deref());
            let image = egui::ColorImage::from_rgba_unmultiplied([width, rows.max(1)], if rows == 0 { &[0, 0, 0, 255][..] } else { &rgba });
            let texture = ui.ctx().load_texture("pixels", image, egui::TextureOptions::NEAREST);
            self.pixels.shown = Some((key, texture, rows));
        }
        let Some((_, texture, rows)) = self.pixels.shown.as_ref().map(|s| (s.0, s.1.clone(), s.2)) else { return };
        let shown_bytes = (rows * row).min(len - start);
        ui.horizontal(|ui| {
            if ui.add_enabled(start > 0, egui::Button::new("Earlier").small()).on_hover_text("Move back by what is shown.").clicked() {
                jump = Some(start.saturating_sub(shown_bytes.max(row)));
            }
            if ui.add_enabled(start + shown_bytes < len, egui::Button::new("Later").small()).on_hover_text("Move on by what is shown.").clicked() {
                jump = Some(start + shown_bytes);
            }
            for (label, step) in [("- row", -(row as isize)), ("+ row", row as isize), ("- byte", -1), ("+ byte", 1)] {
                if ui.add(egui::Button::new(label).small()).on_hover_text("Shift the start to line the picture up.").clicked() {
                    jump = Some(start.saturating_add_signed(step));
                }
            }
            let colours = match (format.palette_size(), &palette) {
                (Some(_), Some(_)) => String::new(),
                (Some(n), None) if !self.pixels.palette_text.trim().is_empty() => format!(", grey: no {n} colours there"),
                (Some(_), None) => ", grey: no palette".to_string(),
                _ => String::new(),
            };
            ui.weak(format!("Showing {start:06X} to {:06X}: {width} x {rows} pixels, {row} bytes per row{colours}", start + shown_bytes));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Save PNG...").on_hover_text("Save the picture as shown, without the zoom.").clicked() {
                    save = true;
                }
            });
        });
        if let Some(start) = jump {
            self.set_pixel_start(start);
        }
        ui.separator();
        let zoom = self.pixels.zoom as f32;
        let mut clicked = None;
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            let size = Vec2::new(width as f32 * zoom, rows.max(1) as f32 * zoom);
            let resp = ui.add(egui::Image::new(egui::load::SizedTexture::new(texture.id(), size)).sense(egui::Sense::click()));
            if let Some(pos) = resp.hover_pos() {
                let (x, y) = (((pos.x - resp.rect.left()) / zoom) as usize, ((pos.y - resp.rect.top()) / zoom) as usize);
                let address = start + y * row + (x * row / width).min(row.saturating_sub(1));
                if address < len {
                    let resp = resp.on_hover_text_at_pointer(format!("{address:06X}   (column {x}, row {y})\nClick to show in Memory"));
                    if resp.clicked() {
                        clicked = Some(address);
                    }
                }
            }
        });
        if let Some(address) = clicked {
            self.hex.goto(address);
            self.tab = Tab::Memory;
        }
        if save {
            let (rgba, rows) = render_with(&self.buffer[start..], width, PIXEL_ROWS, format, palette.as_deref());
            if rows > 0 {
                let png = crate::codec::png_encode(width as u32, rows as u32, &rgba);
                self.save_bytes(png, format!("pixels_{start:06X}_{width}x{rows}.png"), format!("picture from {start:06X}"));
            }
        }
    }

    fn log(&mut self, kind: LogKind, s: impl Into<String>) {
        self.log.push((kind, s.into()));
        if self.log.len() > 2000 {
            self.log.drain(..500);
        }
    }

    fn chip(&self) -> Option<&chipdb::Chip> {
        self.chip.map(|i| &self.db.chips[i])
    }

    fn select_chip(&mut self, i: usize) {
        self.chip = Some(i);
        let c = &self.db.chips[i];
        let size = c.size as usize;
        let msg = format!(
            "Selected {} ({}, {}, voltage {}){}",
            c.display_name(),
            c.family.label(),
            c.size_text(),
            c.vcc_text(),
            if c.supported() { "" } else { " - not yet supported" }
        );
        self.settings.last_chip = Some(c.name.clone());
        if self.buffer.len() < size {
            self.buffer.resize(size, 0xFF);
        } else if self.buffer.len() > size && self.file_name.is_none() {
            self.buffer.truncate(size);
        }
        self.log(LogKind::Info, msg);
    }

    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self, kind: JobKind, job: Job) {
        if self.busy() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cx = ops::Context {
            tx,
            cancel: cancel.clone(),
            skip_ff: self.settings.skip_ff,
            i2c_speed: I2cSpeed::ALL[self.settings.i2c_speed as usize & 3],
            i2c_pins: self.i2c_pins,
            usb_access: UsbAccess::from_code(self.settings.usb_access),
            contact_check: self.settings.contact_check,
            backup_dir: if self.settings.auto_backup { platform::backup_dir() } else { None },
            read_passes: self.settings.read_passes,
            slow_spi: self.settings.slow_spi,
        };
        self.log(LogKind::Info, format!("{} started.", kind.label()));
        std::thread::spawn(move || ops::run(job, cx));
        self.progress = Some((0.0, kind.label().to_string()));
        self.job = Some(Running { kind, rx, cancel });
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        let kind = job.kind;
        let mut done = None;
        let mut msgs = Vec::new();
        while let Ok(m) = job.rx.try_recv() {
            msgs.push(m);
        }
        for m in msgs {
            match m {
                Msg::Log(s) => {
                    let k = if s.starts_with("Warning") { LogKind::Warn } else { LogKind::Info };
                    self.log(k, s);
                }
                Msg::Progress(f, s) => self.progress = Some((f, s)),
                Msg::Done(r) => done = Some(r),
            }
        }
        if let Some(r) = done {
            self.job = None;
            self.progress = None;
            match r {
                Err(e) => {
                    if kind == JobKind::Bus {
                        if let Some(text) = self.console.sending.take() {
                            self.console_push(crate::bus::LineKind::Command, format!("> {text}"));
                        }
                        self.console_push(crate::bus::LineKind::Error, format!("  {e}"));
                    }
                    self.log(LogKind::Error, format!("{} failed: {e}", kind.label()))
                }
                Ok(outcome) => {
                    self.log(LogKind::Good, format!("{} done.", kind.label()));
                    self.handle_outcome(outcome);
                }
            }
        }
    }

    fn handle_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Data(d) => {
                // notes on an unsaved read stay, since the same chip was most likely read again
                if self.file_name.is_some() {
                    self.notes.clear();
                }
                self.buffer = d;
                self.file_name = None;
                self.hex.goto(0);
                if self.notebook.as_ref().is_some_and(|n| n.save_reads) {
                    self.save_to_notebook();
                }
            }
            Outcome::Status(s) => self.dialogs.sreg = Some(s),
            Outcome::Bus { lines, reply, registers } => {
                self.console.sending = None;
                self.console.lines.extend(lines);
                if let Some((addr, now)) = registers {
                    match self.registers.get(&addr) {
                        Some(before) => self.console.lines.extend(crate::bus::register_changes(before, &now)),
                        None => self.console.lines.push(crate::bus::Line::new(crate::bus::LineKind::Note, "  Read them again later to see which registers changed.")),
                    }
                    self.registers.insert(addr, now);
                }
                if reply.is_some() {
                    self.console.reply = reply;
                }
                self.console_trim();
            }
            Outcome::Detected { id, i2c, sfdp } => {
                if !id.is_empty() {
                    let hex: String = id.iter().map(|b| format!("{b:02X}")).collect();
                    self.detected_id = Some(hex.clone());
                    let mut matches = self.db.find_by_id(&id);
                    // A chip found by an earlier Detect is replaced below, not offered as a match.
                    matches.retain(|&i| !self.db.chips[i].name.starts_with("Unlisted "));
                    if let Some(info) = sfdp {
                        let page = if info.page_reported { format!("{}-byte pages", info.page) } else { "no page size given".to_string() };
                        self.log(LogKind::Info, format!("The chip describes itself: {}, {page}.", chipdb::human_size(info.size)));
                        // When the chip states its size, prefer the list entries that agree with it.
                        let agreeing: Vec<usize> = matches.iter().copied().filter(|&i| self.db.chips[i].size == info.size).collect();
                        if !agreeing.is_empty() {
                            matches = agreeing;
                        } else if !matches.is_empty() {
                            self.log(LogKind::Warn, format!("The chip list gives a different size for ID {hex} than the chip reports. Check the choice against the chip's marking."));
                        }
                    }
                    match matches.len() {
                        0 => match sfdp {
                            Some(info) => {
                                let brand = self.db.maker_name(id[0]).unwrap_or_else(|| "Unknown".into());
                                let chip = chipdb::Chip::self_described(&id, info.size, info.page, brand);
                                let i = self.db.add_or_replace(chip);
                                self.log(LogKind::Good, format!("ID {hex} is not in the chip list, so the size and page size the chip reports are used."));
                                self.select_chip(i);
                            }
                            None => self.log(LogKind::Warn, format!("ID {hex} is not in the chip list and the chip does not describe itself. Pick the chip manually with Search.")),
                        },
                        1 => self.select_chip(matches[0]),
                        n => {
                            self.log(LogKind::Info, format!("ID {hex} matches {n} chips. Choose one."));
                            self.search.open = true;
                            self.search.results = matches;
                            self.search.selected = None;
                            self.search.title = Some(format!("Chips with ID {hex}"));
                        }
                    }
                } else if !i2c.is_empty() {
                    let list = i2c.iter().map(|a| format!("0x{a:02X}")).collect::<Vec<_>>().join(", ");
                    self.log(LogKind::Info, format!("I2C memory answered at {list}. I2C chips cannot report their size: choose the 24Cxx type with Search."));
                    self.search.open = true;
                    self.search.query = "24c".into();
                    self.search.title = None;
                    self.search.results = self.db.search("24c").into_iter().filter(|&i| self.db.chips[i].family == Family::I2c).collect();
                } else {
                    self.log(LogKind::Warn, "No chip answered. Check that the chip is seated correctly (pin 1 orientation) and the adapter matches it.");
                }
            }
        }
    }

    // ------------------------------------------------------------ actions

    fn job_chip(&mut self) -> Option<chipdb::Chip> {
        match self.chip() {
            None => {
                self.log(LogKind::Warn, "Select a chip first (Detect or Search).");
                None
            }
            Some(c) if !c.supported() => {
                let msg = format!("{} is listed but not yet supported by this version.", c.display_name());
                self.log(LogKind::Warn, msg);
                None
            }
            Some(c) => Some(c.clone()),
        }
    }

    fn write_steps(&self) -> WriteSteps {
        WriteSteps {
            unprotect: self.settings.write_unprotect,
            erase: self.settings.write_erase,
            blank_check: self.settings.write_blank,
            write: true,
            verify: self.settings.write_verify,
        }
    }

    fn do_action(&mut self, kind: JobKind) {
        match kind {
            JobKind::Detect => self.start(kind, Job::Detect),
            JobKind::Status => self.start(kind, Job::ReadStatus),
            _ => {
                let Some(chip) = self.job_chip() else { return };
                let job = match kind {
                    JobKind::Read => Job::Read(chip),
                    JobKind::Write => {
                        if self.buffer.len() > chip.size as usize {
                            self.log(LogKind::Warn, format!("The buffer is larger than the chip; only the first {} will be written.", chip.size_text()));
                        }
                        Job::Write { chip, data: self.buffer.clone(), steps: self.write_steps() }
                    }
                    JobKind::Erase => Job::Erase(chip),
                    JobKind::Blank => Job::BlankCheck(chip),
                    JobKind::Verify => Job::Verify { chip, data: self.buffer.clone() },
                    JobKind::Unprotect => Job::Unprotect(chip),
                    JobKind::WriteChanged => Job::WriteChanged { chip, data: self.buffer.clone() },
                    _ => return,
                };
                self.start(kind, job);
            }
        }
    }

    fn open_dialog(&mut self, action: FileAction) {
        if self.pending_file.is_some() {
            return;
        }
        if action == FileAction::ExtractFolder || action == FileAction::NotebookFolder {
            let title = if action == FileAction::ExtractFolder { "Choose where to put the folder of extracted files" } else { "Choose the folder that holds this board's files" };
            self.pending_file = Some((action, platform::spawn_folder_dialog(title.into())));
            return;
        }
        let dumps = || vec![("Memory dumps (*.bin;*.hex;*.rom;*.eep)", "*.bin;*.hex;*.rom;*.eep;*.ihx"), ("All files", "*.*")];
        let (save, title, filters, name, ext) = match action {
            FileAction::ExtractFolder | FileAction::NotebookFolder => return,
            FileAction::CompareOpen => (false, "Open the dump to compare with", dumps(), String::new(), "bin"),
            FileAction::ReplaceRegion => (false, "Open the file to put in its place", vec![("All files", "*.*")], String::new(), "bin"),
            FileAction::PlaceFile => (false, "Open the file to put in the buffer", vec![("All files", "*.*")], String::new(), "bin"),
            FileAction::Open => (
                false,
                "Open file",
                vec![("Memory dumps (*.bin;*.hex;*.rom;*.eep)", "*.bin;*.hex;*.rom;*.eep;*.ihx"), ("All files", "*.*")],
                String::new(),
                "bin",
            ),
            FileAction::Save => {
                let name = self
                    .file_name
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .or_else(|| self.chip().map(|c| format!("{}.bin", c.display_name())))
                    .unwrap_or_else(|| "dump.bin".into());
                (true, "Save buffer", vec![("Binary file (*.bin)", "*.bin"), ("Intel HEX (*.hex)", "*.hex"), ("All files", "*.*")], name, "bin")
            }
            FileAction::ChipList => (false, "Load chip list", vec![("Chip list (*.dat;*.xml)", "*.dat;*.xml"), ("All files", "*.*")], String::new(), "dat"),
            FileAction::ScriptOpen => (false, "Run bus script", vec![("Bus script (*.txt)", "*.txt"), ("All files", "*.*")], String::new(), "txt"),
            FileAction::ScriptSave => (true, "Save commands as a script", vec![("Bus script (*.txt)", "*.txt"), ("All files", "*.*")], "bus-script.txt".to_string(), "txt"),
            FileAction::SaveBytes => {
                let name = self.pending_save.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                if name.ends_with(".txt") {
                    (true, "Save", vec![("Text file (*.txt)", "*.txt"), ("All files", "*.*")], name, "txt")
                } else {
                    (true, "Save", vec![("Binary file (*.bin)", "*.bin"), ("All files", "*.*")], name, "bin")
                }
            }
        };
        let rx = platform::spawn_dialog(
            save,
            title.into(),
            filters.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            name,
            ext.into(),
        );
        self.pending_file = Some((action, rx));
    }

    fn poll_file_dialog(&mut self) {
        let Some((action, rx)) = &self.pending_file else { return };
        let action = *action;
        let Ok(result) = rx.try_recv() else { return };
        self.pending_file = None;
        let path = match result {
            Ok(Some(path)) => path,
            Ok(None) => {
                self.pending_save = None;
                self.replace_target = None;
                self.place_target = None;
                return;
            }
            Err(e) => {
                self.log(LogKind::Error, e);
                return;
            }
        };
        match action {
            FileAction::Open => self.open_file(path),
            FileAction::Save => match crate::fileio::save(&path, &self.buffer) {
                Ok(()) => {
                    self.log(LogKind::Good, format!("Saved {} bytes to {}", self.buffer.len(), path.display()));
                    self.settings.add_recent(path.clone());
                    self.file_name = Some(path);
                    self.notes_changed();
                }
                Err(e) => self.log(LogKind::Error, e),
            },
            FileAction::ChipList => match ChipDb::load_file(&path) {
                Ok(db) => {
                    let n = db.chips.len();
                    self.db = db;
                    self.chip = None;
                    self.settings.chip_list = Some(path);
                    self.log(LogKind::Good, format!("Chip list loaded: {n} chips."));
                }
                Err(e) => self.log(LogKind::Error, format!("Could not load the chip list: {e}")),
            },
            FileAction::ScriptOpen => match std::fs::read_to_string(&path) {
                Ok(text) => {
                    self.console_push(crate::bus::LineKind::Note, format!("Running script {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                    match crate::bus::parse_script(&text) {
                        Ok(commands) if commands.is_empty() => self.console_push(crate::bus::LineKind::Error, "  The script has no commands."),
                        Ok(commands) => {
                            self.console.sending = None;
                            self.start(JobKind::Bus, Job::Bus(commands))
                        }
                        Err(e) => self.console_push(crate::bus::LineKind::Error, format!("  {e} Nothing was run.")),
                    }
                }
                Err(e) => self.console_push(crate::bus::LineKind::Error, format!("Cannot read {}: {e}", path.display())),
            },
            FileAction::ScriptSave => {
                let mut text = String::from("# Bus script for Burnish ChipFlash\n");
                for line in &self.console.history {
                    text.push_str(line);
                    text.push('\n');
                }
                match std::fs::write(&path, text) {
                    Ok(()) => self.console_push(crate::bus::LineKind::Note, format!("Saved {} commands to {}", self.console.history.len(), path.display())),
                    Err(e) => self.console_push(crate::bus::LineKind::Error, format!("Cannot write {}: {e}", path.display())),
                }
            }
            FileAction::ExtractFolder => self.extract_all(&path),
            FileAction::NotebookFolder => self.open_notebook(&path, true),
            FileAction::ReplaceRegion => self.replace_region(&path),
            FileAction::PlaceFile => self.place_file(&path),
            FileAction::CompareOpen => match crate::fileio::load(&path) {
                Ok(data) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    self.log(LogKind::Info, format!("Comparing the buffer with {} ({} bytes).", path.display(), data.len()));
                    self.compare = Some(CompareState { name, data, diff: None, selected: None, scroll_to: None, rows: None });
                    self.tab = Tab::Compare;
                }
                Err(e) => self.log(LogKind::Error, e),
            },
            FileAction::SaveBytes => {
                if let Some(pending) = self.pending_save.take() {
                    match std::fs::write(&path, &pending.data) {
                        Ok(()) => self.log(LogKind::Good, format!("Saved {} ({} bytes) to {}", pending.what, pending.data.len(), path.display())),
                        Err(e) => self.log(LogKind::Error, format!("Cannot write {}: {e}", path.display())),
                    }
                }
            }
        }
    }

    /// Ask where to save `data`, then write it there.
    fn save_bytes(&mut self, data: Vec<u8>, name: String, what: String) {
        if self.pending_file.is_some() {
            return;
        }
        self.pending_save = Some(PendingSave { data, name, what });
        self.open_dialog(FileAction::SaveBytes);
    }

    /// Start of the region after `index` in the firmware map, or the end of the buffer.
    fn map_next_start(&self, index: usize) -> usize {
        let Some(state) = &self.fwmap else { return self.buffer.len() };
        let offset = state.map.regions[index].offset;
        state.map.regions.iter().map(|r| r.offset).find(|&o| o > offset).unwrap_or(self.buffer.len())
    }

    /// Write everything the firmware map lists into a new folder inside `parent`.
    fn extract_all(&mut self, parent: &std::path::Path) {
        let Some(state) = &self.fwmap else { return };
        let name = self.file_name.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "buffer".into());
        match crate::extract::save_all(&self.buffer, &state.map.regions, parent, &name) {
            Ok(summary) => {
                self.log(LogKind::Good, format!("Saved {} items, {} unpacked copies and {} files from archives and file systems to {}. The file index.txt there lists them.", summary.saved, summary.unpacked, summary.files, summary.folder.display()));
                for problem in summary.problems.iter().take(5) {
                    self.log(LogKind::Error, format!("Problem: {problem}."));
                }
                if summary.problems.len() > 5 {
                    self.log(LogKind::Error, format!("{} more problems are not shown.", summary.problems.len() - 5));
                }
                if let Err(e) = platform::open_folder(&summary.folder) {
                    self.log(LogKind::Error, e);
                }
            }
            Err(e) => self.log(LogKind::Error, format!("Saving stopped: {e}.")),
        }
    }

    /// Save a region of the firmware map to a file.
    fn carve_region(&mut self, index: usize) {
        let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() else { return };
        let range = region.extent(self.map_next_start(index));
        let Some(bytes) = self.buffer.get(range.clone()) else {
            self.log(LogKind::Error, "That region is no longer inside the buffer. Rescan the map.");
            return;
        };
        let name = format!("{}_{:06X}.bin", region.slug(), region.offset);
        self.save_bytes(bytes.to_vec(), name, format!("{} from {:06X}", region.kind, region.offset));
    }

    /// Unpack the compressed data of a region and save the result to a file.
    fn unpack_region(&mut self, index: usize) {
        let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() else { return };
        let Some((packing, at)) = region.unpack else { return };
        let Some(packed) = self.buffer.get(at..) else { return };
        match crate::unpack::unpack(packing, packed) {
            Ok(unpacked) => {
                let checked = if unpacked.verified { "checksum correct" } else { "this format carries no checksum to confirm it" };
                self.log(LogKind::Good, format!("Unpacked {} at {:06X}: {} bytes ({checked}).", packing.label(), at, unpacked.data.len()));
                let ext = crate::fwmap::extension_for(&unpacked.data);
                let name = format!("{}_{:06X}_unpacked.{ext}", region.slug(), region.offset);
                self.save_bytes(unpacked.data, name, format!("unpacked {} from {:06X}", packing.label(), at));
            }
            Err(e) => self.log(LogKind::Error, format!("Could not unpack the {} data at {:06X}: {e}.", packing.label(), at)),
        }
    }

    /// The Secrets tab: keys, credentials, tokens, addresses and crypto
    /// constants found in the buffer.
    fn secrets_view(&mut self, ui: &mut egui::Ui) {
        use crate::secrets::Kind;
        if self.buffer.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new("Nothing to search yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Read a chip or open a file. Keys, password hashes, Wi-Fi and login details, tokens, addresses and the fingerprints of cryptographic algorithms are gathered here.");
            });
            return;
        }
        let fingerprint = buffer_fingerprint(&self.buffer);
        let mut rescan = false;
        let mut save_list = false;
        if !self.secrets.as_ref().is_some_and(|s| s.fingerprint == fingerprint) {
            let scan = crate::secrets::scan(&self.buffer);
            self.secrets = Some(SecretsState { fingerprint, finds: scan.finds, capped: scan.capped });
        }
        let Some(state) = &self.secrets else { return };
        let tally = crate::secrets::tally(&state.finds);
        let weak = ui.visuals().weak_text_color();

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let total = state.finds.len();
            if ui.selectable_label(self.secrets_kind.is_none(), format!("All ({total})")).clicked() {
                self.secrets_kind = None;
            }
            for (kind, n) in &tally {
                if ui.selectable_label(self.secrets_kind == Some(*kind), format!("{} ({n})", kind.label())).clicked() {
                    self.secrets_kind = Some(*kind);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Rescan").on_hover_text("Search the buffer again after editing it.").clicked() {
                    rescan = true;
                }
                if ui.add_enabled(total > 0, egui::Button::new("Save list...")).on_hover_text("Save the finds shown, with their offsets, to a text file.").clicked() {
                    save_list = true;
                }
            });
        });
        if rescan {
            // the next frame finds no list and searches again
            self.secrets = None;
            ui.ctx().request_repaint();
            return;
        }
        if state.finds.is_empty() {
            ui.add_space(8.0);
            ui.label("Nothing was found.");
            ui.weak("Keys, hashes and credentials turn up mostly in Linux-based firmware. A bare game or appliance dump may hold none, which is not a sign that the search failed.");
            return;
        }
        ui.weak("These are leads matched by shape, not proof. Click an offset to show it in the Memory tab.");
        if state.capped {
            ui.colored_label(WARN, format!("The search stopped at its limit of {} finds, so finds in text towards the end of the buffer are missing. Keys and algorithm tables are always searched in full.", crate::secrets::MAX_FINDS));
        }
        ui.add_space(2.0);
        ui.separator();

        let shown: Vec<&crate::secrets::Find> = state.finds.iter().filter(|f| self.secrets_kind.is_none_or(|k| f.kind == k)).collect();
        let digits = if self.buffer.len() > 1 << 24 { 8 } else { 6 };
        let mut jump: Option<(usize, usize)> = None;
        // rows of a fixed height, so only the ones in view are laid out
        let row_height = 20.0;
        let widths = [digits as f32 * 8.0 + 12.0, 170.0, 150.0];
        ui.horizontal(|ui| {
            for (h, w) in ["Offset", "Type", "Name"].into_iter().zip(widths) {
                cell(ui, w, row_height, |ui| {
                    ui.label(RichText::new(h).small().strong().color(weak));
                });
            }
            ui.label(RichText::new("Detail").small().strong().color(weak));
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_height, shown.len(), |ui, rows| {
            for f in &shown[rows] {
                ui.horizontal(|ui| {
                    ui.set_height(row_height);
                    let danger = matches!(f.kind, Kind::PrivateKey | Kind::PasswordHash);
                    cell(ui, widths[0], row_height, |ui| {
                        if ui.link(RichText::new(format!("{:0digits$X}", f.offset)).monospace()).on_hover_text("Show in Memory").clicked() {
                            jump = Some((f.offset, f.len));
                        }
                    });
                    cell(ui, widths[1], row_height, |ui| {
                        let label = RichText::new(f.kind.label());
                        ui.add(egui::Label::new(if danger { label.color(BAD) } else { label }).truncate());
                    });
                    cell(ui, widths[2], row_height, |ui| {
                        ui.add(egui::Label::new(f.what).truncate());
                    });
                    ui.add(egui::Label::new(RichText::new(&f.detail).monospace().size(11.5)).truncate()).on_hover_text(&f.detail);
                });
            }
        });
        if let Some((at, len)) = jump.filter(|j| j.0 < self.buffer.len()) {
            self.hex.select(at, (at + len.max(1) - 1).min(self.buffer.len() - 1));
            self.tab = Tab::Memory;
        }
        if save_list {
            let mut text = format!("Finds in {}\r\n", self.file_name.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "the buffer".into()));
            text += "These are leads matched by shape, not proof.\r\n\r\n";
            for f in &shown {
                text += &format!("{:0digits$X}\t{}\t{}\t{}\r\n", f.offset, f.kind.label(), f.what, f.detail);
            }
            self.save_bytes(text.into_bytes(), "secrets.txt".into(), "the list of finds".into());
        }
    }

    /// Take in whatever the serial port sent since the last frame. This runs
    /// every frame, whichever tab is shown, so nothing piles up unread and a
    /// lost port is noticed at once.
    fn poll_serial(&mut self, ctx: &egui::Context) {
        let serial = &mut self.serial;
        let Some(port) = &serial.port else { return };
        let mut lost: Option<String> = None;
        while let Ok(msg) = port.rx.try_recv() {
            match msg {
                crate::serial::FromPort::Data(bytes) => {
                    for &b in &bytes {
                        let c = match b {
                            b'\r' => continue,
                            0x20..=0x7E | b'\n' | b'\t' => b as char,
                            _ => '.',
                        };
                        serial.log.push(c);
                        if c == '\n' {
                            serial.dump.push_line(&serial.line);
                            serial.line.clear();
                        } else if serial.line.len() < 4096 {
                            serial.line.push(c);
                        }
                    }
                }
                crate::serial::FromPort::Closed(reason) => lost = Some(reason),
            }
        }
        // keep the last part of a long log, cut at the start of a line
        const KEEP: usize = 1 << 20;
        if serial.log.len() > KEEP + (KEEP >> 3) {
            let mut cut = serial.log.len() - KEEP;
            while !serial.log.is_char_boundary(cut) {
                cut += 1;
            }
            if let Some(line_end) = serial.log[cut..].find('\n') {
                cut += line_end + 1;
            }
            serial.log.drain(..cut);
        }
        if let Some(reason) = lost {
            self.serial.port = None;
            self.log(LogKind::Warn, format!("The serial port closed: {reason}"));
        }
        // look again soon; less often while the Serial tab is not the one shown
        let wait = if self.tab == Tab::Serial { 50 } else { 250 };
        ctx.request_repaint_after(std::time::Duration::from_millis(wait));
    }

    /// The Serial tab: a terminal for a device's debug (UART) port, and a way
    /// to pull a boot loader's memory dump into the buffer.
    fn serial_view(&mut self, ui: &mut egui::Ui) {
        let connected = self.serial.port.is_some();
        let (mut connect, mut disconnect, mut refresh, mut clear, mut save, mut capture, mut send_now) = (false, false, false, false, false, false, false);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!connected, |ui| {
                egui::ComboBox::from_id_salt("serial_port")
                    .selected_text(if self.serial.selected.is_empty() { "(port)".to_string() } else { self.serial.selected.clone() })
                    .show_ui(ui, |ui| {
                        for p in &self.serial.ports {
                            ui.selectable_value(&mut self.serial.selected, p.clone(), p);
                        }
                    });
                if ui.button("Refresh").on_hover_text("List the serial ports again.").clicked() {
                    refresh = true;
                }
                egui::ComboBox::from_id_salt("serial_baud").selected_text(format!("{} baud", self.serial.baud)).show_ui(ui, |ui| {
                    for b in crate::serial::BAUDS {
                        ui.selectable_value(&mut self.serial.baud, b, format!("{b} baud"));
                    }
                });
            });
            if connected {
                if ui.button("Disconnect").clicked() {
                    disconnect = true;
                }
                ui.colored_label(GOOD, format!("Connected to {}", self.serial.port.as_ref().map(|p| p.name()).unwrap_or("")));
            } else if ui.add_enabled(!self.serial.selected.is_empty(), egui::Button::new("Connect")).clicked() {
                connect = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Clear").on_hover_text("Empty the log and forget the memory dump gathered so far.").clicked() {
                    clear = true;
                }
                if ui.add_enabled(!self.serial.log.is_empty(), egui::Button::new("Save log...")).clicked() {
                    save = true;
                }
                if ui.add_enabled(self.serial.dump.largest() > 0, egui::Button::new("Dump to buffer")).on_hover_text("Load the memory dump the device printed (as a boot loader's 'md' command does) into the buffer. The rows are gathered as they arrive, so a dump longer than the log shown here is still whole.").clicked() {
                    capture = true;
                }
                egui::ComboBox::from_id_salt("serial_order").selected_text(self.serial.order.label()).show_ui(ui, |ui| {
                    for order in crate::serial::WordOrder::ALL {
                        ui.selectable_value(&mut self.serial.order, order, order.label());
                    }
                })
                .response
                .on_hover_text("A dump prints each word as a number, so on a little-endian device its bytes come out reversed. Automatic tells from the text column beside the hex, when the dump has one.");
            });
        });
        ui.separator();

        // the received text
        let gathered = self.serial.dump.largest();
        let height = ui.available_height() - if gathered > 0 { 112.0 } else { 90.0 };
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).max_height(height.max(80.0)).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&self.serial.log).monospace().size(12.0)).selectable(true).wrap());
            if self.serial.log.is_empty() {
                ui.weak("No data yet. A CH341 switched to UART mode, or any USB-to-serial adapter, shows up here as a port. Connect, then power the board to see its boot log. Untested on hardware so far.");
            }
        });
        if gathered > 0 {
            let more = if self.serial.dump.full() { " The limit was reached; later rows are left out." } else { "" };
            ui.weak(format!("Memory dump seen so far: {gathered} bytes.{more}"));
        }
        ui.separator();

        // the line to send
        ui.horizontal(|ui| {
            ui.label("Send:");
            let edit = ui.add_enabled(connected, egui::TextEdit::singleline(&mut self.serial.input).desired_width(360.0).hint_text("a command for the device"));
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                send_now = true;
            }
            if ui.add_enabled(connected, egui::Button::new("Send")).clicked() {
                send_now = true;
            }
            egui::ComboBox::from_id_salt("serial_eol").selected_text(self.serial.newline.label()).show_ui(ui, |ui| {
                for nl in [Newline::Lf, Newline::Cr, Newline::CrLf, Newline::None] {
                    ui.selectable_value(&mut self.serial.newline, nl, nl.label());
                }
            });
            ui.weak("the line ending to add");
        });

        if refresh {
            self.serial.ports = crate::serial::ports();
            if self.serial.ports.is_empty() {
                self.log(LogKind::Info, "No serial ports were found. Plug in the adapter (a CH341 in UART mode, or another USB-to-serial adapter) and refresh.");
            }
        }
        if connect {
            match crate::serial::open(&self.serial.selected, self.serial.baud) {
                Ok(port) => {
                    self.log(LogKind::Good, format!("Opened {} at {} baud.", self.serial.selected, self.serial.baud));
                    self.serial.port = Some(port);
                }
                Err(e) => self.log(LogKind::Error, e),
            }
        }
        if disconnect {
            self.serial.port = None;
            self.log(LogKind::Info, "Serial port closed.");
        }
        if clear {
            self.serial.log.clear();
            self.serial.line.clear();
            self.serial.dump = Default::default();
        }
        if send_now && self.serial.port.is_some() {
            let mut line = std::mem::take(&mut self.serial.input);
            line.push_str(self.serial.newline.bytes());
            if let Some(port) = &self.serial.port {
                if let Err(e) = port.send(line.as_bytes()) {
                    self.log(LogKind::Error, e);
                } else {
                    // echo what we sent into the log so it reads as a transcript
                    self.serial.log.push_str(&line);
                }
            }
        }
        if save {
            self.save_bytes(self.serial.log.clone().into_bytes(), "serial-log.txt".into(), "the serial log".into());
        }
        if capture {
            match self.serial.dump.best(self.serial.order) {
                Some(dump) => {
                    let n = dump.bytes.len();
                    let full = self.serial.dump.full();
                    self.buffer = dump.bytes;
                    self.file_name = None;
                    self.notes.clear();
                    self.hex.goto(0);
                    self.edited();
                    self.tab = Tab::Memory;
                    let others = if dump.runs > 1 { format!(" The device printed {} separate dumps; this is the largest.", dump.runs) } else { String::new() };
                    self.log(LogKind::Good, format!("Read {n} bytes of a memory dump starting at {:08X} into the buffer.{others} Save it with File > Save.", dump.start));
                    if !dump.order_known {
                        self.log(LogKind::Warn, "The dump prints words of several bytes and has no text column to tell their byte order from, so they were taken as printed. If the text in the Strings tab looks scrambled, set the byte order to \"words reversed\" in the Serial tab and press Dump to buffer again.");
                    } else if dump.order == crate::serial::WordOrder::LowFirst && self.serial.order == crate::serial::WordOrder::Auto {
                        self.log(LogKind::Info, "The text column showed the device is little-endian, so the bytes of each printed word were reversed.");
                    }
                    if full {
                        self.log(LogKind::Warn, "The dump reached the size limit; rows after that were left out.");
                    }
                }
                None => self.log(LogKind::Warn, "No memory-dump lines have arrived. The reader expects lines of an address, then hex words, as a boot loader's 'md' command prints."),
            }
        }
    }

    /// The Strings tab: readable text found in the buffer, with a filter.
    fn strings_browser(&mut self, ui: &mut egui::Ui) {
        if self.buffer.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new("No text to show yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Read a chip or open a file, and the readable text in it is listed here.");
            });
            return;
        }
        let fingerprint = buffer_fingerprint(&self.buffer);
        let mut rescan = !self.strings.as_ref().is_some_and(|s| s.fingerprint == fingerprint && s.min_chars == self.strings_min);
        let mut save_list = false;
        ui.horizontal(|ui| {
            ui.label("Filter:");
            ui.add(egui::TextEdit::singleline(&mut self.strings_query).hint_text("text to look for, any letter case").desired_width(240.0));
            if ui.add_enabled(!self.strings_query.is_empty(), egui::Button::new("Clear").small()).clicked() {
                self.strings_query.clear();
            }
            ui.add_space(8.0);
            ui.label("Shortest:");
            egui::ComboBox::from_id_salt("strings_min").width(56.0).selected_text(format!("{}", self.strings_min)).show_ui(ui, |ui| {
                for n in [4usize, 6, 8, 12, 16, 24] {
                    ui.selectable_value(&mut self.strings_min, n, format!("{n} characters"));
                }
            });
            ui.checkbox(&mut self.strings_words_only, "Words only").on_hover_text("Hide strings that look like chance bytes: few letters, or no three letters in a row.");
            ui.checkbox(&mut self.strings_varied_only, "No repeats").on_hover_text("Hide runs of one repeated character or a short repeated pattern, as padding and pictures produce.");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Rescan").on_hover_text("Search the buffer again after editing it.").clicked() {
                    rescan = true;
                }
                if ui.button("Save list...").on_hover_text("Save the strings shown, with their offsets, to a text file.").clicked() {
                    save_list = true;
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.weak("Try:");
            for word in ["http", "passw", "admin", "key", "version", "/etc/", "root", "debug"] {
                if ui.add(egui::Button::new(word).small()).clicked() {
                    self.strings_query = word.to_string();
                }
            }
        });
        if rescan || self.strings.as_ref().is_some_and(|s| s.min_chars != self.strings_min) {
            let found = crate::strings::find(&self.buffer, self.strings_min);
            self.strings = Some(StringsState { fingerprint, min_chars: self.strings_min, found, shown: Vec::new(), shown_for: ("\u{0}".into(), false, false) });
        }
        let Some(state) = &mut self.strings else { return };
        let wanted = (self.strings_query.clone(), self.strings_words_only, self.strings_varied_only);
        if state.shown_for != wanted {
            let needle = self.strings_query.to_ascii_lowercase();
            let words_only = self.strings_words_only;
            let varied_only = self.strings_varied_only;
            state.shown = state
                .found
                .iter()
                .enumerate()
                .filter(|(_, f)| (!words_only || crate::strings::looks_like_text(&self.buffer, f)) && (!varied_only || crate::strings::varied(&self.buffer, f)) && crate::strings::contains(&self.buffer, f, needle.as_bytes()))
                .map(|(i, _)| i as u32)
                .collect();
            state.shown_for = wanted;
        }
        let weak = ui.visuals().weak_text_color();
        let capped = if state.found.len() >= crate::strings::MAX_STRINGS { " (the list is cut off at this number; raise the shortest length to see the rest)" } else { "" };
        ui.label(
            RichText::new(if self.strings_query.is_empty() {
                format!("{} of {} strings shown{capped}", state.shown.len(), state.found.len())
            } else {
                format!("{} of {} strings contain \"{}\"{capped}", state.shown.len(), state.found.len(), self.strings_query)
            })
            .small()
            .color(weak),
        );
        ui.separator();

        let digits = if self.buffer.len() > 1 << 24 { 8 } else { 6 };
        let row_height = 20.0;
        let mut jump: Option<crate::strings::Found> = None;
        let mut copy: Option<String> = None;
        let buffer = &self.buffer;
        let state = &*state;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_height, state.shown.len(), |ui, rows| {
            for row in rows {
                let f = &state.found[state.shown[row] as usize];
                ui.horizontal(|ui| {
                    ui.set_height(row_height);
                    if ui.link(RichText::new(format!("{:0digits$X}", f.offset)).monospace()).on_hover_text("Show in Memory").clicked() {
                        jump = Some(*f);
                    }
                    ui.label(RichText::new(format!("{:>5}{}", f.chars(), if f.wide { " w" } else { "  " })).monospace().color(weak)).on_hover_text(if f.wide {
                        "Length in characters. w: two bytes per character."
                    } else {
                        "Length in characters."
                    });
                    let shown = crate::strings::text(buffer, f, 300);
                    let label = ui.add(egui::Label::new(RichText::new(&shown).monospace()).truncate().sense(egui::Sense::click()));
                    label.context_menu(|ui| {
                        if ui.button("Copy text").clicked() {
                            copy = Some(crate::strings::text(buffer, f, usize::MAX));
                            ui.close();
                        }
                        if ui.button("Copy offset").clicked() {
                            copy = Some(format!("{:0digits$X}", f.offset));
                            ui.close();
                        }
                    });
                });
            }
        });
        if state.shown.is_empty() {
            ui.weak("No strings match. Try a shorter filter, a smaller shortest length, or untick Words only.");
        }
        if let Some(text) = copy {
            ui.ctx().copy_text(text);
        }
        if save_list {
            let mut text = String::new();
            for &i in &state.shown {
                let f = &state.found[i as usize];
                text.push_str(&format!("{:0digits$X}\t{}\n", f.offset, crate::strings::text(buffer, f, usize::MAX)));
            }
            let count = state.shown.len();
            self.save_bytes(text.into_bytes(), "strings.txt".into(), format!("{count} strings"));
        }
        if let Some(f) = jump {
            self.hex.select(f.offset, f.offset + f.len - 1);
            self.tab = Tab::Memory;
        }
    }

    // ------------------------------------------------------------ bus console

    fn console_push(&mut self, kind: crate::bus::LineKind, text: impl Into<String>) {
        self.console.lines.push(crate::bus::Line::new(kind, text));
        self.console_trim();
    }

    fn console_trim(&mut self) {
        if self.console.lines.len() > 5000 {
            self.console.lines.drain(..1000);
        }
    }

    /// Run one typed command line.
    fn console_run(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if text.eq_ignore_ascii_case("help") || text == "?" {
            self.console_push(crate::bus::LineKind::Command, "> help");
            for line in crate::bus::HELP {
                self.console_push(crate::bus::LineKind::Note, format!("  {line}"));
            }
            return;
        }
        match crate::bus::parse_line(text) {
            Ok(Some(command)) => {
                if self.console.history.last().map(String::as_str) != Some(command.text.as_str()) {
                    self.console.history.push(command.text.clone());
                }
                self.console.recall = None;
                self.console.sending = Some(command.text.clone());
                self.start(JobKind::Bus, Job::Bus(vec![command]));
            }
            Ok(None) => {}
            Err(e) => {
                self.console_push(crate::bus::LineKind::Command, format!("> {text}"));
                self.console_push(crate::bus::LineKind::Error, format!("  {e}"));
            }
        }
    }

    /// The Bus tab: type raw SPI and I2C commands and see the replies.
    fn bus_console(&mut self, ui: &mut egui::Ui) {
        use crate::bus::LineKind;
        let busy = self.busy();
        let mut run: Option<String> = None;
        ui.horizontal(|ui| {
            let button_room = 70.0;
            let edit = egui::TextEdit::singleline(&mut self.console.input)
                .font(egui::TextStyle::Monospace)
                .hint_text("spi 9F read 3    i2c 50 write 00 read 16    scan    help")
                .desired_width((ui.available_width() - button_room).max(120.0));
            let r = ui.add(edit);
            if self.console.focus {
                r.request_focus();
                self.console.focus = false;
            }
            if r.has_focus() && !self.console.history.is_empty() {
                let (up, down) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
                let last = self.console.history.len() - 1;
                if up {
                    let at = self.console.recall.map(|p| p.saturating_sub(1)).unwrap_or(last);
                    self.console.recall = Some(at);
                    self.console.input = self.console.history[at].clone();
                } else if down {
                    match self.console.recall {
                        Some(p) if p < last => {
                            self.console.recall = Some(p + 1);
                            self.console.input = self.console.history[p + 1].clone();
                        }
                        Some(_) => {
                            self.console.recall = None;
                            self.console.input.clear();
                        }
                        None => {}
                    }
                }
            }
            let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui.add_enabled(!busy, egui::Button::new("Run").min_size(Vec2::new(54.0, 0.0))).clicked();
            if (entered || clicked) && !busy {
                run = Some(std::mem::take(&mut self.console.input));
                self.console.focus = true;
            } else if entered {
                self.console.focus = true;
            }
        });
        ui.add_space(2.0);
        let mut action: Option<&str> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (label, command, tip) in [
                ("I2C scan", "scan", "Look for I2C devices at every address."),
                ("SPI ID", "spi 9F read 3", "Ask an SPI flash chip for its ID."),
                ("SPI status", "spi 05 read 1", "Read an SPI flash chip's status register."),
                ("SPI description", "spi 5A 00 00 00 00 read 16", "Read the start of an SPI flash chip's parameter table."),
            ] {
                if ui.add_enabled(!busy, egui::Button::new(label).small()).on_hover_text(format!("{tip}\n{command}")).clicked() {
                    run = Some(command.to_string());
                }
            }
            ui.separator();
            if ui.add_enabled(!busy, egui::Button::new("Run script...").small()).on_hover_text("Run the commands in a text file, one per line.").clicked() {
                action = Some("open");
            }
            if ui.add_enabled(!self.console.history.is_empty(), egui::Button::new("Save as script...").small()).on_hover_text("Save the commands run so far to a text file.").clicked() {
                action = Some("save");
            }
            let reply_len = self.console.reply.as_ref().map(Vec::len).unwrap_or(0);
            if ui
                .add_enabled(reply_len > 0, egui::Button::new("Reply to buffer").small())
                .on_hover_text(if reply_len > 0 { format!("Replace the buffer with the {reply_len} bytes of the last reply.") } else { "Nothing has been read yet.".to_string() })
                .clicked()
            {
                action = Some("buffer");
            }
            if ui.add_enabled(!self.console.lines.is_empty(), egui::Button::new("Copy").small()).on_hover_text("Copy the whole transcript.").clicked() {
                action = Some("copy");
            }
            if ui.add_enabled(!self.console.lines.is_empty(), egui::Button::new("Clear").small()).clicked() {
                action = Some("clear");
            }
        });
        ui.weak("Commands are sent to the chip exactly as typed. The connection check, write protection handling and automatic backup do not apply here.");
        ui.separator();

        let visuals = ui.visuals().clone();
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            if self.console.lines.is_empty() {
                ui.add_space(6.0);
                ui.weak("Nothing sent yet. Try one of the buttons above, or type help.");
            }
            for line in &self.console.lines {
                let color = match line.kind {
                    LineKind::Command => ACCENT,
                    LineKind::Reply => visuals.strong_text_color(),
                    LineKind::Note => visuals.text_color(),
                    LineKind::Error => BAD,
                };
                ui.label(RichText::new(&line.text).monospace().color(color));
            }
        });

        match action {
            Some("open") => self.open_dialog(FileAction::ScriptOpen),
            Some("save") => self.open_dialog(FileAction::ScriptSave),
            Some("buffer") => {
                if let Some(reply) = self.console.reply.clone() {
                    self.log(LogKind::Info, format!("The buffer now holds the {} bytes of the last bus reply.", reply.len()));
                    self.notes.clear();
                    self.buffer = reply;
                    self.file_name = None;
                    self.hex.goto(0);
                    self.tab = Tab::Memory;
                }
            }
            Some("copy") => {
                let text = self.console.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
                ui.ctx().copy_text(text);
            }
            Some("clear") => self.console.lines.clear(),
            _ => {}
        }
        if let Some(text) = run {
            self.console_run(&text);
        }
    }

    /// Put the newest automatic backup into the buffer, ready to be written back.
    fn load_latest_backup(&mut self) {
        match platform::backup_dir().and_then(|dir| crate::backup::latest(&dir)) {
            Some(path) => {
                self.open_file(path.clone());
                if self.file_name.as_ref() == Some(&path) {
                    self.log(LogKind::Info, "The latest backup is in the buffer. Select the chip it came from and press Write to restore it.");
                }
            }
            None => self.log(LogKind::Warn, "There are no backups yet. One is saved each time a chip is about to be written or erased."),
        }
    }

    fn open_file(&mut self, path: PathBuf) {
        match crate::fileio::load(&path) {
            Ok(mut data) => {
                let size = self.chip().map(|c| c.size as usize);
                self.log(LogKind::Good, format!("Opened {} ({} bytes)", path.display(), data.len()));
                if let Some(size) = size {
                    if data.len() < size {
                        data.resize(size, 0xFF);
                    } else if data.len() > size {
                        self.log(LogKind::Warn, "The file is larger than the selected chip.");
                    }
                }
                self.buffer = data;
                self.hex.goto(0);
                self.settings.add_recent(path.clone());
                self.notes = crate::notes::load(&path);
                if !self.notes.is_empty() {
                    self.log(LogKind::Info, format!("{} notes for this file were loaded.", self.notes.len()));
                }
                self.file_name = Some(path);
            }
            Err(e) => self.log(LogKind::Error, e),
        }
    }

    fn new_buffer(&mut self) {
        let size = self.chip().map(|c| c.size as usize).unwrap_or(0);
        self.buffer = vec![0xFF; size];
        self.notes.clear();
        self.file_name = None;
        self.hex.goto(0);
        self.log(LogKind::Info, "New empty buffer.");
    }

    // ------------------------------------------------------------ UI pieces

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.theme_applied == Some(self.settings.dark) {
            return;
        }
        self.theme_applied = Some(self.settings.dark);
        let dark = self.settings.dark;
        let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.selection.bg_fill = ACCENT.gamma_multiply(if dark { 0.45 } else { 0.6 });
        v.hyperlink_color = ACCENT;
        let radius = CornerRadius::same(6);
        v.widgets.noninteractive.corner_radius = radius;
        v.widgets.inactive.corner_radius = radius;
        v.widgets.hovered.corner_radius = radius;
        v.widgets.active.corner_radius = radius;
        v.widgets.open.corner_radius = radius;
        v.window_corner_radius = CornerRadius::same(10);
        if dark {
            v.panel_fill = Color32::from_rgb(24, 26, 31);
            v.window_fill = Color32::from_rgb(30, 33, 39);
            v.extreme_bg_color = Color32::from_rgb(17, 19, 23);
            v.faint_bg_color = Color32::from_rgb(32, 35, 42);
            v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 44, 52);
            v.widgets.inactive.bg_fill = Color32::from_rgb(40, 44, 52);
        } else {
            v.panel_fill = Color32::from_rgb(244, 245, 248);
            v.extreme_bg_color = Color32::WHITE;
        }
        ctx.set_visuals(v);
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = Vec2::new(8.0, 6.0);
            s.spacing.button_padding = Vec2::new(10.0, 5.0);
            s.spacing.interact_size.y = 26.0;
        });
    }

    fn card<R>(&self, ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        let v = ui.visuals().clone();
        Frame::new()
            .fill(v.faint_bg_color)
            .stroke(Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(title).small().strong().color(v.weak_text_color()));
                ui.add_space(2.0);
                add(ui)
            })
            .inner
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New buffer").clicked() {
                    self.new_buffer();
                    ui.close();
                }
                if ui.button("Open file...").clicked() {
                    self.open_dialog(FileAction::Open);
                    ui.close();
                }
                if ui.add_enabled(!self.buffer.is_empty(), egui::Button::new("Save as...")).clicked() {
                    self.open_dialog(FileAction::Save);
                    ui.close();
                }
                ui.menu_button("Recent files", |ui| {
                    if self.settings.recent.is_empty() {
                        ui.weak("No recent files");
                    }
                    for p in self.settings.recent.clone() {
                        if ui.button(p.display().to_string()).clicked() {
                            self.open_file(p);
                            ui.close();
                        }
                    }
                });
                if ui.add_enabled(!self.buffer.is_empty(), egui::Button::new("Compare with file...")).on_hover_text("Open a second dump and see where it differs from the buffer.").clicked() {
                    self.open_dialog(FileAction::CompareOpen);
                    ui.close();
                }
                ui.separator();
                if ui.button("Load latest backup").clicked() {
                    self.load_latest_backup();
                    ui.close();
                }
                if ui.button("Open backup folder").clicked() {
                    match platform::backup_dir() {
                        Some(dir) => {
                            if let Err(e) = platform::open_folder(&dir) {
                                self.log(LogKind::Error, e);
                            }
                        }
                        None => self.log(LogKind::Error, "No backup folder is available on this system."),
                    }
                    ui.close();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Chip", |ui| {
                let busy = self.busy();
                if ui.button("Search chip list...").clicked() {
                    self.open_search(None);
                    ui.close();
                }
                if ui.add_enabled(!busy, egui::Button::new("Detect")).clicked() {
                    self.do_action(JobKind::Detect);
                    ui.close();
                }
                ui.separator();
                for (k, label) in [
                    (JobKind::Read, "Read"),
                    (JobKind::Write, "Write..."),
                    (JobKind::WriteChanged, "Write changes only..."),
                    (JobKind::Erase, "Erase..."),
                    (JobKind::Blank, "Blank check"),
                    (JobKind::Verify, "Verify"),
                ] {
                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                        self.request(k);
                        ui.close();
                    }
                }
                ui.separator();
                if ui.add_enabled(!busy, egui::Button::new("Remove write protection...")).clicked() {
                    self.request(JobKind::Unprotect);
                    ui.close();
                }
                if ui.add_enabled(!busy, egui::Button::new("Status register...")).clicked() {
                    self.do_action(JobKind::Status);
                    ui.close();
                }
                ui.separator();
                if ui.button("Load chip list file...").clicked() {
                    self.open_dialog(FileAction::ChipList);
                    ui.close();
                }
            });
            ui.menu_button("Buffer", |ui| {
                let has = !self.buffer.is_empty();
                if ui.add_enabled(has, egui::Button::new("Go to address...")).clicked() {
                    self.dialogs.goto = Some(String::new());
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Find...")).clicked() {
                    self.dialogs.find = Some((String::new(), true));
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Fill...")).clicked() {
                    self.dialogs.fill = Some(("FF".into(), "0".into(), format!("{:X}", self.buffer.len().saturating_sub(1))));
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Put a file at an address...")).on_hover_text("Copy a file's bytes over the buffer, starting at an address you choose. Nothing else is moved or changed.").clicked() {
                    self.dialogs.place = Some(format!("{:06X}", self.hex.selection().0));
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Clear (fill with FF)")).clicked() {
                    self.buffer.iter_mut().for_each(|b| *b = 0xFF);
                    self.log(LogKind::Info, "Buffer cleared.");
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Swap high and low bytes")).clicked() {
                    for pair in self.buffer.chunks_exact_mut(2) {
                        pair.swap(0, 1);
                    }
                    self.log(LogKind::Info, "Swapped byte order of every 16-bit word.");
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(has, egui::Button::new("Copy selection as hex")).clicked() {
                    self.copy_selection(ui.ctx());
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Save selection to file...")).on_hover_text("Save the selected bytes of the Memory tab as their own file.").clicked() {
                    let (a, b) = self.hex.selection();
                    if let Some(bytes) = self.buffer.get(a..=b) {
                        self.save_bytes(bytes.to_vec(), format!("selection_{a:06X}-{b:06X}.bin"), format!("the selection {a:06X}-{b:06X}"));
                    }
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Select all")).clicked() {
                    self.hex.anchor = Some(0);
                    self.hex.cursor = self.buffer.len() - 1;
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(has, egui::Button::new("Transform a range...")).on_hover_text("Undo simple scrambling or packing of a range: XOR with a key, run-length unpacking and the like. The result can be saved or opened; the buffer is not changed.").clicked() {
                    self.open_transform();
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("Checksums...")).on_hover_text("Work out the checksums of a range, find where one is stored, and update it after an edit.").clicked() {
                    let (a, b) = self.hex.selection();
                    let range = if b > a { (a, b + 1) } else { (0, self.buffer.len()) };
                    self.open_checksums(range);
                    ui.close();
                }
                if ui.add_enabled(has, egui::Button::new("CRC32 checksum")).clicked() {
                    let crc = crate::codec::crc32(&self.buffer);
                    self.dialogs.crc = Some(format!("{crc:08X}"));
                    self.log(LogKind::Info, format!("CRC32 of buffer: {crc:08X}"));
                    ui.close();
                }
            });
            ui.menu_button("Options", |ui| {
                ui.checkbox(&mut self.settings.contact_check, "Check the connection before each operation");
                ui.checkbox(&mut self.settings.auto_backup, "Back up the chip before writing or erasing");
                ui.checkbox(&mut self.settings.skip_ff, "Skip empty (FF) pages when writing");
                ui.menu_button("Read the chip", |ui| {
                    ui.radio_value(&mut self.settings.read_passes, 1, "Once");
                    ui.radio_value(&mut self.settings.read_passes, 3, "3 times, keeping the most common value of each byte");
                    ui.radio_value(&mut self.settings.read_passes, 5, "5 times, keeping the most common value of each byte");
                });
                ui.checkbox(&mut self.settings.slow_spi, "Slow SPI clock").on_hover_text("Clock SPI chips by hand instead of at full speed. For long wires and chips read on their board. Far slower: meant for small chips and for checking that a chip answers at all.");
                ui.menu_button("I2C bus speed", |ui| {
                    for (i, s) in I2cSpeed::ALL.iter().enumerate() {
                        ui.radio_value(&mut self.settings.i2c_speed, i as u8, s.label());
                    }
                });
                ui.menu_button("USB access", |ui| {
                    for a in UsbAccess::ALL {
                        ui.radio_value(&mut self.settings.usb_access, a.code(), a.label());
                    }
                });
                ui.menu_button("Bytes per row", |ui| {
                    ui.radio_value(&mut self.settings.bytes_per_row, 16, "16");
                    ui.radio_value(&mut self.settings.bytes_per_row, 32, "32");
                });
                ui.separator();
                ui.checkbox(&mut self.settings.load_last_chip, "Load last chip on start");
                ui.checkbox(&mut self.settings.keep_history, "Remember recent files");
                ui.checkbox(&mut self.settings.dark, "Dark theme");
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Wiring for the selected chip").clicked() {
                    self.tab = Tab::Wiring;
                    ui.close();
                }
                if ui.button("Reading a chip on its board").clicked() {
                    self.dialogs.on_board = true;
                    ui.close();
                }
                if ui.button("USB access...").clicked() {
                    self.dialogs.driver = true;
                    ui.close();
                }
                if ui.button("About").clicked() {
                    self.dialogs.about = true;
                    ui.close();
                }
            });
        });
    }

    fn request(&mut self, kind: JobKind) {
        match kind {
            JobKind::Write => self.confirm = Some(Confirm::Write),
            JobKind::WriteChanged => self.confirm = Some(Confirm::WriteChanged),
            JobKind::Erase => self.confirm = Some(Confirm::Erase),
            JobKind::Unprotect => self.confirm = Some(Confirm::Unprotect),
            k => self.do_action(k),
        }
        if self.confirm.is_some() && self.job_chip().is_none() {
            self.confirm = None;
        }
    }

    fn copy_selection(&mut self, ctx: &egui::Context) {
        let (a, b) = self.hex.selection();
        if b >= self.buffer.len() {
            return;
        }
        let text = self.buffer[a..=b].iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ");
        ctx.copy_text(text);
        self.log(LogKind::Info, format!("Copied {} bytes.", b - a + 1));
    }

    fn open_search(&mut self, title: Option<String>) {
        self.search.open = true;
        self.search.title = title;
        self.search.focus = true;
        self.search.results = self.db.search(&self.search.query);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy();
        let has_chip = self.chip().is_some_and(|c| c.supported());
        let spi = self.chip().is_some_and(|c| c.family.is_spi() && c.supported());
        let has_buf = !self.buffer.is_empty();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let h = 34.0;
            if icons::button(ui, Icon::New, "New", true, h).on_hover_text("New empty buffer").clicked() {
                self.new_buffer();
            }
            if icons::button(ui, Icon::Open, "Open", true, h).on_hover_text("Open a file into the buffer (Ctrl+O)").clicked() {
                self.open_dialog(FileAction::Open);
            }
            if icons::button(ui, Icon::Save, "Save", has_buf, h).on_hover_text("Save the buffer to a file (Ctrl+S)").clicked() {
                self.open_dialog(FileAction::Save);
            }
            ui.separator();
            if icons::button(ui, Icon::Detect, "Detect", !busy, h).on_hover_text("Read the chip ID and pick it from the list").clicked() {
                self.do_action(JobKind::Detect);
            }
            if icons::button(ui, Icon::Read, "Read", !busy && has_chip, h).on_hover_text("Read the chip into the buffer").clicked() {
                self.do_action(JobKind::Read);
            }
            if icons::button(ui, Icon::Write, "Write", !busy && has_chip, h)
                .on_hover_text("Write the buffer to the chip, using the write steps chosen on the left")
                .clicked()
            {
                self.request(JobKind::Write);
            }
            if icons::button(ui, Icon::Erase, "Erase", !busy && has_chip, h).on_hover_text("Erase the whole chip").clicked() {
                self.request(JobKind::Erase);
            }
            ui.separator();
            if icons::button(ui, Icon::Blank, "Blank check", !busy && has_chip, h).on_hover_text("Check that the chip is empty").clicked() {
                self.do_action(JobKind::Blank);
            }
            if icons::button(ui, Icon::Verify, "Verify", !busy && has_chip, h).on_hover_text("Compare the chip with the buffer").clicked() {
                self.do_action(JobKind::Verify);
            }
            ui.separator();
            if icons::button(ui, Icon::Unlock, "Unprotect", !busy && spi, h).on_hover_text("Clear the block-protection bits of an SPI chip").clicked() {
                self.request(JobKind::Unprotect);
            }
            if icons::button(ui, Icon::Status, "Status", !busy, h).on_hover_text("Read and edit the SPI status registers").clicked() {
                self.do_action(JobKind::Status);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if busy && icons::button_colored(ui, Icon::Stop, "Cancel", true, h, Some(BAD.gamma_multiply(0.85))).clicked() {
                    if let Some(j) = &self.job {
                        j.cancel.store(true, Ordering::Relaxed);
                    }
                }
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let chip = self.chip().cloned();
        self.card(ui, "CHIP", |ui| match &chip {
            None => {
                ui.label(RichText::new("No chip selected").size(16.0).strong());
                ui.weak("Use Detect to read the chip ID, or Search to pick it from the list.");
            }
            Some(c) => {
                ui.label(RichText::new(c.display_name()).size(18.0).strong().color(ACCENT));
                if let Some(cm) = &c.comment {
                    ui.weak(cm.trim_matches(|ch| ch == '(' || ch == ')'));
                }
                ui.add_space(4.0);
                egui::Grid::new("chip_grid").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, v: String| {
                        ui.weak(k);
                        ui.label(v);
                        ui.end_row();
                    };
                    row(ui, "Type", c.family.label().into());
                    row(ui, "Maker", c.brand.clone());
                    row(ui, "Size", if c.size >= 1024 { format!("{} ({} bytes)", c.size_text(), c.size) } else { c.size_text() });
                    row(ui, "Page", c.page_text());
                    row(ui, "Voltage", c.vcc_text());
                    if c.id.is_some() {
                        row(ui, "ID", c.id_text());
                    }
                    if let Some(kb) = c.block_erase_kb {
                        row(ui, "Block erase", format!("{kb} KB"));
                    }
                    if c.dies > 1 {
                        row(ui, "Dies", c.dies.to_string());
                    }
                    if c.family == Family::Microwire {
                        row(ui, "Organization", format!("{} bit", c.microwire_word_bits()));
                    }
                });
                ui.add_space(4.0);
                if c.supported() {
                    icons::label(ui, Icon::Dot, GOOD, RichText::new("Supported").color(GOOD).small());
                } else {
                    icons::label(ui, Icon::Dot, WARN, RichText::new("Not yet supported in this version").color(WARN).small());
                }
                if c.vcc.starts_with("1.8") {
                    icons::label(ui, Icon::Warning, WARN, RichText::new("1.8 V chip: use a 1.8 V adapter").color(WARN).small());
                }
            }
        });
        ui.add_space(6.0);
        let busy = self.busy();
        ui.columns(2, |cols| {
            let w = cols[0].available_width();
            if icons::button_wide(&mut cols[0], Icon::Search, "Search", true, 30.0, w).clicked() {
                self.open_search(None);
            }
            if icons::button_wide(&mut cols[1], Icon::Detect, "Detect", !busy, 30.0, w).clicked() {
                self.do_action(JobKind::Detect);
            }
        });
        ui.add_space(6.0);

        if chip.as_ref().is_some_and(|c| c.family.is_i2c() && c.addr_type != Some(0)) {
            let pins = self.i2c_pins;
            let mut toggle = None;
            self.card(ui, "I2C DEVICE ADDRESS", |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for b in ["1", "0", "1", "0"] {
                        ui.add_enabled(false, egui::Button::new(b).min_size(Vec2::new(24.0, 24.0)));
                    }
                    for bit in (0..3).rev() {
                        let on = pins & (1 << bit) != 0;
                        if ui
                            .add(egui::Button::new(if on { "1" } else { "0" }).selected(on).min_size(Vec2::new(24.0, 24.0)))
                            .on_hover_text(format!("Address pin A{bit}"))
                            .clicked()
                        {
                            toggle = Some(bit);
                        }
                    }
                });
                ui.weak(format!("Address 0x{:02X}. Set A2-A0 to match how the chip's address pins are wired.", 0x50 | pins));
            });
            if let Some(bit) = toggle {
                self.i2c_pins ^= 1 << bit;
            }
            ui.add_space(6.0);
        }

        let mut s = self.settings.clone();
        self.card(ui, "WRITE STEPS", |ui| {
            ui.checkbox(&mut s.auto_backup, "Back up the chip first").on_hover_text("Before a write or an erase, the chip is read and saved to the backup folder.");
            ui.checkbox(&mut s.write_unprotect, "Remove protection first");
            ui.checkbox(&mut s.write_erase, "Erase before writing");
            ui.checkbox(&mut s.write_blank, "Blank check after erase");
            ui.checkbox(&mut s.write_verify, "Verify after writing");
            ui.checkbox(&mut s.skip_ff, "Skip empty (FF) pages");
        });
        self.settings = s;
        ui.add_space(6.0);

        let presence = self.programmer;
        let mut show_driver = false;
        let speed = I2cSpeed::ALL[self.settings.i2c_speed as usize & 3].label();
        let access = UsbAccess::from_code(self.settings.usb_access).label();
        self.card(ui, "PROGRAMMER", |ui| {
            ui.horizontal(|ui| {
                let (c, t) = match presence {
                    Presence::VendorDriver => (GOOD, "CH341A connected (chip maker's driver)"),
                    Presence::RawUsb => (GOOD, "CH341A connected (raw USB)"),
                    Presence::Absent => (BAD, "CH341A not found"),
                };
                icons::label(ui, Icon::Dot, c, t);
            });
            if presence == Presence::Absent {
                ui.weak("Plug in the programmer. It works with the chip maker's CH341 driver, the WinUSB driver, or libusb.");
            }
            ui.weak(format!("USB access: {access}"));
            ui.weak(format!("I2C speed: {speed}"));
            if ui.link("About USB access").clicked() {
                show_driver = true;
            }
        });
        if show_driver {
            self.dialogs.driver = true;
        }
    }

    fn bottom_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Log").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    self.log.clear();
                }
                if ui.small_button("Copy").clicked() {
                    let text = self.log.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join("\n");
                    ui.ctx().copy_text(text);
                }
            });
        });
        Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                    for (k, s) in &self.log {
                        let c = match k {
                            LogKind::Info => ui.visuals().text_color(),
                            LogKind::Good => GOOD,
                            LogKind::Warn => WARN,
                            LogKind::Error => BAD,
                        };
                        ui.label(RichText::new(s).monospace().size(12.5).color(c));
                    }
                });
            });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((f, what)) = &self.progress {
                ui.add(
                    egui::ProgressBar::new(*f)
                        .desired_width(260.0)
                        .desired_height(16.0)
                        .text(format!("{what}  {:.0}%", f * 100.0))
                        .fill(ACCENT.gamma_multiply(0.8)),
                );
            } else {
                ui.weak("Ready");
            }
            ui.separator();
            let name = self
                .file_name
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "(no file)".into());
            ui.weak(format!("File: {name}"));
            ui.separator();
            ui.weak(format!("Buffer: {}", chipdb::human_size(self.buffer.len() as u64)));
            if !self.buffer.is_empty() {
                ui.separator();
                let (a, b) = self.hex.selection();
                if b > a {
                    ui.weak(format!("Selection: {a:06X}-{b:06X} ({} bytes)", b - a + 1));
                } else {
                    ui.weak(format!("Address: {a:06X}"));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let supported = self.db.chips.iter().filter(|c| c.supported()).count();
                ui.weak(format!("{} chips in list, {supported} supported", self.db.chips.len()));
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Memory, RichText::new("Memory").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Map, RichText::new("Map").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Strings, RichText::new("Strings").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Secrets, RichText::new("Secrets").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Pixels, RichText::new("Pixels").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Compare, RichText::new("Compare").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Notes, RichText::new("Notes").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Serial, RichText::new("Serial").size(14.0));
            if ui.selectable_value(&mut self.tab, Tab::Bus, RichText::new("Bus").size(14.0)).clicked() {
                self.console.focus = true;
            }
            ui.selectable_value(&mut self.tab, Tab::Notebook, RichText::new("Notebook").size(14.0));
            ui.selectable_value(&mut self.tab, Tab::Wiring, RichText::new("Wiring").size(14.0));
            if let Some(id) = &self.detected_id {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("Last detected ID: {id}"));
                });
            }
        });
        ui.separator();
        match self.tab {
            Tab::Memory => {
                if self.buffer.is_empty() {
                    let mut action = None;
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.3);
                        ui.label(RichText::new("The buffer is empty").size(20.0).strong());
                        ui.add_space(4.0);
                        ui.weak("Select a chip, read it, or open a file to see its contents here.");
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let w = 400.0;
                            ui.add_space((ui.available_width() - w).max(0.0) / 2.0);
                            if icons::button(ui, Icon::Detect, "Detect chip", true, 32.0).clicked() {
                                action = Some(0);
                            }
                            if icons::button(ui, Icon::Search, "Search chip", true, 32.0).clicked() {
                                action = Some(1);
                            }
                            if icons::button(ui, Icon::Open, "Open file", true, 32.0).clicked() {
                                action = Some(2);
                            }
                        });
                    });
                    match action {
                        Some(0) => self.do_action(JobKind::Detect),
                        Some(1) => self.open_search(None),
                        Some(2) => self.open_dialog(FileAction::Open),
                        _ => {}
                    }
                } else {
                    let dark = self.settings.dark;
                    let theme = Theme {
                        accent: ACCENT,
                        text: ui.visuals().strong_text_color(),
                        dim: ui.visuals().weak_text_color().gamma_multiply(0.8),
                        addr: if dark { Color32::from_rgb(125, 140, 170) } else { Color32::from_rgb(90, 105, 135) },
                        stripe: if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 5) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 8) },
                    };
                    let per_row = self.settings.bytes_per_row;
                    self.refresh_diff();
                    let noted: Vec<(std::ops::Range<usize>, Color32)> = self.notes.iter().map(|n| (n.offset..n.offset + n.len, note_color(n.color))).collect();
                    let diffs = self.compare.as_ref().and_then(|c| c.diff.as_ref()).map(|d| d.2.areas.as_slice()).unwrap_or(&[]);
                    let marks = crate::hexview::Marks { notes: &noted, diffs, diff_color: diff_color(dark) };
                    if self.hex.ui(ui, &mut self.buffer, per_row, &theme, &marks) {
                        self.edited();
                    }
                }
            }
            Tab::Map => self.firmware_map(ui),
            Tab::Strings => self.strings_browser(ui),
            Tab::Secrets => self.secrets_view(ui),
            Tab::Pixels => self.pixel_view(ui),
            Tab::Compare => self.compare_view(ui),
            Tab::Notes => self.notes_view(ui),
            Tab::Notebook => self.notebook_view(ui),
            Tab::Bus => self.bus_console(ui),
            Tab::Serial => self.serial_view(ui),
            Tab::Wiring => self.wiring(ui),
        }
    }

    /// The Map tab: an entropy strip of the whole buffer and a list of the
    /// known formats found in it.
    fn firmware_map(&mut self, ui: &mut egui::Ui) {
        if self.buffer.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new("Nothing to map yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Read a chip or open a file, and its layout is shown here.");
            });
            return;
        }
        let fingerprint = buffer_fingerprint(&self.buffer);
        let mut rescan = !self.fwmap.as_ref().is_some_and(|m| m.fingerprint == fingerprint);
        let mut save_all = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Layout of the buffer").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Save all...").on_hover_text("Write every item in the list below to a new folder, with unpacked copies of the compressed ones and an index.").clicked() {
                    save_all = true;
                }
                if ui.button("Rescan").on_hover_text("Scan the buffer again after editing it.").clicked() {
                    rescan = true;
                }
            });
        });
        if rescan {
            self.fwmap = Some(MapState { fingerprint, map: crate::fwmap::analyse(&self.buffer) });
        }
        if save_all {
            self.open_dialog(FileAction::ExtractFolder);
        }
        let Some(state) = &self.fwmap else { return };
        let map = &state.map;
        let dark = self.settings.dark;
        let text = ui.visuals().text_color();
        let weak = ui.visuals().weak_text_color();
        let mono = egui::FontId::monospace(11.5);
        let mut action: Option<MapAction> = None;
        let digits = if map.len > 1 << 24 { 8 } else { 6 };

        // ---- entropy strip, with a lane of marks above it for the regions found
        ui.add_space(4.0);
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 58.0), egui::Sense::click());
        let lane = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + 8.0));
        let strip = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + 10.0), egui::pos2(rect.right(), rect.bottom() - 14.0));
        let columns = strip.width().floor().max(1.0) as usize;
        let block_of = |column: usize| (column * map.blocks.len() / columns).min(map.blocks.len().saturating_sub(1));
        let x_of = |offset: usize| strip.left() + strip.width() * (offset as f32 / map.len.max(1) as f32);
        {
            let p = ui.painter();
            // Runs of columns with the same colour are drawn as one rectangle.
            let mut run_start = 0usize;
            let mut run_color: Option<Color32> = None;
            for column in 0..=columns {
                let color = (column < columns && !map.blocks.is_empty()).then(|| {
                    let (a, b) = (block_of(column), block_of((column + 1).min(columns)).max(block_of(column) + 1).min(map.blocks.len()));
                    let slice = &map.blocks[a..b];
                    if slice.iter().all(|k| k.empty) {
                        empty_color(dark)
                    } else {
                        let filled: Vec<f32> = slice.iter().filter(|k| !k.empty).map(|k| k.entropy).collect();
                        entropy_color(filled.iter().sum::<f32>() / filled.len() as f32, dark)
                    }
                });
                if color != run_color {
                    if let Some(c) = run_color {
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(strip.left() + run_start as f32, strip.top()), egui::pos2(strip.left() + column as f32, strip.bottom())), 0.0, c);
                    }
                    run_start = column;
                    run_color = color;
                }
            }
            for r in &map.regions {
                let x = x_of(r.offset);
                p.line_segment([egui::pos2(x, lane.top()), egui::pos2(x, lane.bottom())], Stroke::new(1.5, text));
            }
            // where the hex view's cursor is
            let cx = x_of(self.hex.cursor.min(map.len.saturating_sub(1)));
            p.line_segment([egui::pos2(cx, strip.top() - 2.0), egui::pos2(cx, strip.bottom() + 2.0)], Stroke::new(1.5, ACCENT));
            for quarter in 0..=4usize {
                let offset = (map.len as u64 * quarter as u64 / 4) as usize;
                let align = match quarter {
                    0 => egui::Align2::LEFT_BOTTOM,
                    4 => egui::Align2::RIGHT_BOTTOM,
                    _ => egui::Align2::CENTER_BOTTOM,
                };
                p.text(egui::pos2(x_of(offset), rect.bottom()), align, format!("{offset:0digits$X}"), mono.clone(), weak);
            }
        }
        if let Some(pos) = resp.hover_pos().filter(|p| strip.x_range().contains(p.x)) {
            let column = ((pos.x - strip.left()) as usize).min(columns - 1);
            let index = block_of(column);
            if let Some(block) = map.blocks.get(index) {
                let start = index * map.block_size;
                let end = (start + map.block_size).min(map.len);
                // regions that begin within a few pixels of the pointer
                let reach = (map.len / columns.max(1)) * 3;
                let near: Vec<&crate::fwmap::Region> = map.regions.iter().filter(|r| r.offset + reach >= start && r.offset < end + reach).take(4).collect();
                let class = map.class_of(block).label();
                if resp.clicked() {
                    action = Some(MapAction::Jump(near.first().map(|r| r.offset).unwrap_or(start)));
                }
                resp.on_hover_ui_at_pointer(|ui| {
                    ui.label(RichText::new(format!("{start:0digits$X} - {:0digits$X}", end - 1)).monospace().strong());
                    if block.empty {
                        ui.label(class);
                    } else {
                        ui.label(format!("{class}: {:.1} of 8 bits per byte", block.entropy));
                    }
                    for r in &near {
                        ui.label(format!("{} at {:0digits$X}", r.kind, r.offset));
                    }
                    ui.weak("Click to show this place in Memory.");
                });
            }
        }

        // ---- the partitions the firmware describes, as a band under the strip
        if let Some(table) = map.partitions.first() {
            let (band, band_resp) = ui.allocate_exact_size(Vec2::new(width, 16.0), egui::Sense::click());
            let inside: Vec<(usize, &crate::partitions::Partition, egui::Rect)> = table
                .parts
                .iter()
                .enumerate()
                .filter(|(_, p)| p.offset < map.len as u64)
                .map(|(i, p)| {
                    let end = p.len.map_or(map.len as u64, |n| (p.offset + n).min(map.len as u64));
                    (i, p, egui::Rect::from_min_max(egui::pos2(x_of(p.offset as usize), band.top()), egui::pos2(x_of(end as usize), band.bottom())))
                })
                .collect();
            let p = ui.painter();
            for (i, part, r) in &inside {
                let fill = if i % 2 == 0 { ACCENT.gamma_multiply(0.32) } else { ACCENT.gamma_multiply(0.16) };
                p.rect_filled(r.shrink2(Vec2::new(0.5, 0.0)), 2.0, fill);
                if r.width() > 14.0 {
                    p.with_clip_rect(r.shrink2(Vec2::new(3.0, 0.0))).text(egui::pos2(r.left() + 3.0, r.center().y), egui::Align2::LEFT_CENTER, &part.name, egui::FontId::proportional(10.5), text);
                }
            }
            if let Some((_, part, _)) = band_resp.hover_pos().and_then(|pos| inside.iter().find(|(_, _, r)| r.x_range().contains(pos.x))) {
                if band_resp.clicked() {
                    action = Some(MapAction::Jump(part.offset as usize));
                }
                band_resp.on_hover_ui_at_pointer(|ui| {
                    ui.label(RichText::new(&part.name).strong());
                    ui.label(RichText::new(format!("{:0digits$X}, {}", part.offset, part.len.map_or("the rest of the chip".to_string(), chipdb::human_size_approx))).monospace());
                    ui.weak("Click to show its start in Memory.");
                });
            }
        }

        // ---- legend and shares
        ui.add_space(4.0);
        let shares = map.shares();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let swatch = |ui: &mut egui::Ui, paint: &dyn Fn(&egui::Painter, egui::Rect), w: f32| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(w, 12.0), egui::Sense::hover());
                paint(ui.painter(), r);
            };
            swatch(ui, &|p, r| { p.rect_filled(r, 2.0, empty_color(dark)); }, 14.0);
            ui.label(RichText::new(format!("Empty (all FF or 00) {:.0}%", shares[0] * 100.0)).small());
            ui.add_space(10.0);
            ui.label(RichText::new("Entropy: low").small().color(weak));
            swatch(
                ui,
                &|p, r| {
                    let steps = 24;
                    for s in 0..steps {
                        let x0 = r.left() + r.width() * s as f32 / steps as f32;
                        let x1 = r.left() + r.width() * (s + 1) as f32 / steps as f32;
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(x0, r.top()), egui::pos2(x1, r.bottom())), 0.0, entropy_color(8.0 * (s as f32 + 0.5) / steps as f32, dark));
                    }
                },
                96.0,
            );
            ui.label(RichText::new("high").small().color(weak));
            ui.add_space(10.0);
            ui.label(RichText::new(format!("Repetitive or text {:.0}%  ·  Code or data {:.0}%  ·  Compressed or encrypted {:.0}%", shares[1] * 100.0, shares[2] * 100.0, shares[3] * 100.0)).small());
        });
        ui.add_space(4.0);
        ui.separator();

        // ---- regions found
        if map.regions.is_empty() {
            ui.add_space(8.0);
            ui.label("No known formats were recognised in this buffer.");
            ui.weak("The strip above still shows where the data is and how dense it looks. High-entropy areas with no match are usually compressed or encrypted in a format this scan does not know.");
        } else {
            let guessed = map.regions.iter().filter(|r| r.guess).count();
            let known = map.regions.len() - guessed;
            let mut summary = format!("{} recognised", if known == 1 { "1 item".to_string() } else { format!("{known} items") });
            if guessed > 0 {
                summary += &format!(", {guessed} more worked out from the shape of the data (shown in grey)");
            }
            ui.label(RichText::new(summary).small().color(weak));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (t, table) in map.partitions.iter().enumerate() {
                    let chip = if table.device.is_empty() { String::new() } else { format!(", for \"{}\"", table.device) };
                    let title = format!("{} partitions, as described by {}{chip}", table.parts.len(), table.source);
                    egui::CollapsingHeader::new(RichText::new(title).small().strong()).id_salt(("fwmap_partitions", t)).default_open(t == 0).show(ui, |ui| {
                        egui::Grid::new(("fwmap_partition_rows", t)).num_columns(5).striped(true).spacing([18.0, 5.0]).show(ui, |ui| {
                            for (i, part) in table.parts.iter().enumerate() {
                                let here = part.offset < map.len as u64;
                                let end = part.len.map_or(map.len as u64, |n| part.offset + n);
                                if here {
                                    if ui.link(RichText::new(format!("{:0digits$X}", part.offset)).monospace()).on_hover_text("Show in Memory").clicked() {
                                        action = Some(MapAction::Jump(part.offset as usize));
                                    }
                                } else {
                                    ui.label(RichText::new(format!("{:0digits$X}", part.offset)).monospace().color(weak));
                                }
                                ui.label(part.len.map_or("the rest".to_string(), chipdb::human_size_approx));
                                ui.label(&part.name);
                                if ui.add_enabled(here, egui::Button::new("Save...").small()).on_hover_text("Save this partition's bytes to a file.").clicked() {
                                    action = Some(MapAction::SavePartition(t, i));
                                }
                                let mut notes: Vec<&str> = Vec::new();
                                if !part.note.is_empty() {
                                    notes.push(&part.note);
                                }
                                if part.read_only {
                                    notes.push("marked read-only");
                                }
                                if !here {
                                    notes.push("begins past the end of this buffer");
                                } else if end > map.len as u64 {
                                    notes.push("runs past the end of this buffer");
                                }
                                ui.label(RichText::new(notes.join("; ")).color(weak));
                                ui.end_row();
                            }
                        });
                    });
                }
                if !map.partitions.is_empty() {
                    ui.weak("The offsets count from the start of the chip, so they fit a dump of the whole chip.");
                    ui.add_space(4.0);
                }
                egui::Grid::new("fwmap_regions").num_columns(5).striped(true).spacing([18.0, 5.0]).show(ui, |ui| {
                    // The buttons come before the details, so long details cannot push them out of view.
                    for h in ["Offset", "Size", "Type", "", "Details"] {
                        ui.label(RichText::new(h).small().strong().color(weak));
                    }
                    ui.end_row();
                    for (index, r) in map.regions.iter().enumerate() {
                        if ui.link(RichText::new(format!("{:0digits$X}", r.offset)).monospace()).on_hover_text("Show in Memory").clicked() {
                            action = Some(MapAction::Jump(r.offset));
                        }
                        ui.label(match r.len {
                            Some(n) => chipdb::human_size_approx(n as u64),
                            None => "-".into(),
                        });
                        if r.guess {
                            ui.label(RichText::new(r.kind).color(weak)).on_hover_text(match r.kind {
                                crate::layout::UNIDENTIFIED => "A section in no format this program knows. Its edges and the description are a best guess.",
                                crate::layout::TABLE => "Rising numbers at regular steps that point to places in the buffer: most likely an archive's list of the files it holds.",
                                _ => "A piece of data that an offset table points to. It ends where the next entry begins.",
                            });
                        } else {
                            ui.label(r.kind);
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let next = map.regions.iter().map(|o| o.offset).find(|&o| o > r.offset).unwrap_or(map.len);
                            let extent = r.extent(next);
                            let tip = if r.len.is_some() {
                                format!("Save these {} to a file.", chipdb::human_size_approx(extent.len() as u64))
                            } else if next < map.len {
                                format!("The format does not state a size, so this saves the {} up to the next item at {next:0digits$X}.", chipdb::human_size_approx(extent.len() as u64))
                            } else {
                                format!("The format does not state a size, so this saves the {} up to the end of the buffer.", chipdb::human_size_approx(extent.len() as u64))
                            };
                            if ui.add_enabled(!extent.is_empty(), egui::Button::new("Save...").small()).on_hover_text(tip).clicked() {
                                action = Some(MapAction::Save(index));
                            }
                            if let Some((packing, _)) = r.unpack {
                                if ui.add(egui::Button::new("Unpack...").small()).on_hover_text(format!("Unpack the {} data and save the result to a file.", packing.label())).clicked() {
                                    action = Some(MapAction::Unpack(index));
                                }
                            }
                            // the same height as the small buttons beside it
                            ui.spacing_mut().button_padding.y = 0.0;
                            ui.spacing_mut().interact_size.y = 0.0;
                            ui.menu_button("More", |ui| {
                                if ui.add_enabled(!extent.is_empty(), egui::Button::new("Replace with a file...")).on_hover_text("Put a file's contents in the buffer in place of this item.").clicked() {
                                    action = Some(MapAction::Replace(index));
                                    ui.close();
                                }
                                if ui.add_enabled(!extent.is_empty(), egui::Button::new("Find its checksum")).on_hover_text("Work out this item's checksums and look for where one is stored.").clicked() {
                                    action = Some(MapAction::Checksum(index));
                                    ui.close();
                                }
                                if ui.button("Add a note").clicked() {
                                    action = Some(MapAction::Note(index));
                                    ui.close();
                                }
                                if r.kind == crate::layout::TABLE && ui.button("Show its rows").on_hover_text("List where each row of the table points, with the name and size it carries.").clicked() {
                                    action = Some(MapAction::Rows(index));
                                    ui.close();
                                }
                                if matches!(r.kind, "cpio archive" | "tar archive" | "SquashFS file system" | "JFFS2 file system") && ui.button("List files").on_hover_text("Browse and save the files inside this item.").clicked() {
                                    action = Some(MapAction::Files(index));
                                    ui.close();
                                }
                            });
                        });
                        let detail = match map.partition_at(r.offset) {
                            Some(part) if r.detail.is_empty() => format!("in \"{}\"", part.name),
                            Some(part) => format!("{}; in \"{}\"", r.detail, part.name),
                            None => r.detail.clone(),
                        };
                        ui.add(egui::Label::new(&detail).extend()).on_hover_text(&detail);
                        ui.end_row();
                    }
                });
            });
        }
        match action {
            Some(MapAction::Jump(offset)) => {
                self.hex.goto(offset.min(self.buffer.len().saturating_sub(1)));
                self.tab = Tab::Memory;
            }
            Some(MapAction::Save(index)) => self.carve_region(index),
            Some(MapAction::Unpack(index)) => self.unpack_region(index),
            Some(MapAction::Replace(index)) => {
                if let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() {
                    let room = region.extent(self.map_next_start(index)).len();
                    self.replace_target = Some((region.offset, room, region.kind.to_string()));
                    self.open_dialog(FileAction::ReplaceRegion);
                }
            }
            Some(MapAction::Checksum(index)) => {
                if let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() {
                    let extent = region.extent(self.map_next_start(index));
                    self.open_checksums((extent.start, extent.end));
                }
            }
            Some(MapAction::Note(index)) => {
                if let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() {
                    let len = region.extent(self.map_next_start(index)).len().max(1);
                    self.add_note(region.offset, len, region.kind.to_string());
                }
            }
            Some(MapAction::Rows(index)) => self.dialogs.table = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).map(|r| r.offset),
            Some(MapAction::Files(index)) => self.open_archive(index),
            Some(MapAction::SavePartition(t, i)) => {
                if let Some(part) = self.fwmap.as_ref().and_then(|s| s.map.partitions.get(t)).and_then(|table| table.parts.get(i)).cloned() {
                    let start = (part.offset as usize).min(self.buffer.len());
                    let end = part.len.map_or(self.buffer.len(), |n| (part.offset + n).min(self.buffer.len() as u64) as usize);
                    let name: String = part.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
                    self.save_bytes(self.buffer[start..end].to_vec(), format!("{name}.bin"), format!("the partition \"{}\" ({start:06X}-{:06X})", part.name, end.saturating_sub(1)));
                }
            }
            None => {}
        }
    }

    fn wiring(&mut self, ui: &mut egui::Ui) {
        let fam = self.chip().map(|c| c.family);
        let (title, pins, note): (&str, [&str; 8], &str) = match fam {
            Some(f) if f.is_i2c() => (
                "24xx I2C EEPROM",
                ["A0", "A1", "A2", "GND", "SDA", "SCL", "WP", "VCC"],
                "Place the chip in the 24xx side of the socket, pin 1 towards the lever. Tie WP to GND to allow writing.",
            ),
            Some(Family::Microwire) => (
                "93xx Microwire EEPROM",
                ["CS", "SK", "DI", "DO", "GND", "ORG", "NC", "VCC"],
                "Use the 93xx adapter. For 8-bit mode join ORG (pin 6) to GND (pin 5); leave ORG open for 16-bit mode, then choose the matching chip variant.",
            ),
            _ => (
                "25xx SPI Flash / EEPROM",
                ["CS", "DO", "WP", "GND", "DI", "CLK", "HOLD", "VCC"],
                "Place the chip in the 25xx side of the socket, pin 1 towards the lever. 1.8 V chips need a voltage adapter.",
            ),
        };
        ui.add_space(10.0);
        ui.label(RichText::new(title).size(18.0).strong());
        ui.weak(note);
        ui.add_space(16.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(520.0), 260.0), egui::Sense::hover());
        let p = ui.painter();
        let body = egui::Rect::from_center_size(rect.center(), Vec2::new(150.0, 200.0));
        let strong = ui.visuals().strong_text_color();
        p.rect_filled(body, 10.0, if self.settings.dark { Color32::from_rgb(45, 49, 58) } else { Color32::from_rgb(60, 64, 72) });
        p.circle_filled(body.left_top() + Vec2::new(22.0, 22.0), 7.0, Color32::from_rgb(110, 115, 125));
        let font = egui::FontId::proportional(14.0);
        let mono = egui::FontId::monospace(13.0);
        for i in 0..4 {
            let y = body.top() + 34.0 + i as f32 * 44.0;
            let lp = egui::Rect::from_min_size(egui::pos2(body.left() - 26.0, y - 7.0), Vec2::new(26.0, 14.0));
            let rp = egui::Rect::from_min_size(egui::pos2(body.right(), y - 7.0), Vec2::new(26.0, 14.0));
            p.rect_filled(lp, 2.0, Color32::from_rgb(190, 195, 205));
            p.rect_filled(rp, 2.0, Color32::from_rgb(190, 195, 205));
            p.text(egui::pos2(lp.left() - 10.0, y), egui::Align2::RIGHT_CENTER, pins[i], font.clone(), strong);
            p.text(egui::pos2(rp.right() + 10.0, y), egui::Align2::LEFT_CENTER, pins[7 - i], font.clone(), strong);
            p.text(egui::pos2(body.left() + 12.0, y), egui::Align2::LEFT_CENTER, format!("{}", i + 1), mono.clone(), Color32::from_gray(200));
            p.text(egui::pos2(body.right() - 12.0, y), egui::Align2::RIGHT_CENTER, format!("{}", 8 - i), mono.clone(), Color32::from_gray(200));
        }
        let name = self.chip().map(|c| c.display_name().to_string()).unwrap_or_else(|| "chip".into());
        p.text(body.center(), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(13.0), Color32::from_gray(230));
    }

    // ------------------------------------------------------------ dialogs

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.search_window(ctx);

        if let Some(c) = self.confirm {
            let chip = self.chip().map(|c| c.display_name().to_string()).unwrap_or_default();
            let backup_note = if self.settings.auto_backup { " The chip is read and backed up first." } else { "" };
            let (title, text, go) = match c {
                Confirm::Write => ("Write chip", format!("Write the buffer to {chip}? The chosen write steps will run (erase, write, verify...).{backup_note}"), "Write"),
                Confirm::WriteChanged => (
                    "Write changes only",
                    format!("Bring {chip} in line with the buffer? The chip is read first, then only the 4 KB sectors that differ are erased and rewritten, and those are checked afterwards.{}", if self.settings.auto_backup { " What was read is kept as a backup." } else { "" }),
                    "Write changes",
                ),
                Confirm::Erase => (
                    "Erase chip",
                    if self.settings.auto_backup {
                        format!("Erase all data on {chip}?{backup_note}")
                    } else {
                        format!("Erase all data on {chip}? This cannot be undone.")
                    },
                    "Erase",
                ),
                Confirm::Unprotect => ("Remove protection", format!("Clear the protection bits of {chip}?"), "Remove"),
            };
            let mut close = false;
            let mut run = false;
            egui::Modal::new(egui::Id::NULL.with("confirm")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(title);
                ui.add_space(6.0);
                ui.label(text);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new(go).color(Color32::WHITE)).fill(ACCENT.gamma_multiply(0.75))).clicked() {
                        run = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
            if run {
                self.confirm = None;
                self.do_action(match c {
                    Confirm::Write => JobKind::Write,
                    Confirm::WriteChanged => JobKind::WriteChanged,
                    Confirm::Erase => JobKind::Erase,
                    Confirm::Unprotect => JobKind::Unprotect,
                });
            } else if close {
                self.confirm = None;
            }
        }

        if let Some(mut text) = self.dialogs.goto.take() {
            let mut open = true;
            let mut go = None;
            egui::Window::new("Go to address").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label("Address (hex):");
                let r = ui.text_edit_singleline(&mut text);
                r.request_focus();
                if ui.button("Go").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    go = usize::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok();
                }
            });
            if let Some(a) = go {
                let a = a.min(self.buffer.len().saturating_sub(1));
                self.hex.goto(a);
                self.hex.focused = true;
            } else if open {
                self.dialogs.goto = Some(text);
            }
        }

        if let Some((mut text, mut as_hex)) = self.dialogs.find.take() {
            let mut open = true;
            let mut find = false;
            egui::Window::new("Find").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut as_hex, true, "Hex bytes");
                    ui.radio_value(&mut as_hex, false, "Text");
                });
                let r = ui.text_edit_singleline(&mut text);
                if ui.button("Find next").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    find = true;
                }
            });
            if find {
                let needle: Option<Vec<u8>> = if as_hex {
                    let clean: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
                    if clean.len() % 2 == 0 && !clean.is_empty() {
                        Some((0..clean.len()).step_by(2).map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap()).collect())
                    } else {
                        None
                    }
                } else if !text.is_empty() {
                    Some(text.as_bytes().to_vec())
                } else {
                    None
                };
                match needle {
                    None => self.log(LogKind::Warn, "Enter something to find (hex: pairs of digits)."),
                    Some(n) => {
                        let start = (self.hex.cursor + 1).min(self.buffer.len());
                        let pos = find_bytes(&self.buffer[start..], &n).map(|p| p + start).or_else(|| find_bytes(&self.buffer, &n));
                        match pos {
                            Some(p) => {
                                self.hex.goto(p);
                                self.hex.anchor = Some(p);
                                self.hex.cursor = p + n.len() - 1;
                                self.log(LogKind::Info, format!("Found at 0x{p:06X}."));
                            }
                            None => self.log(LogKind::Warn, "Not found."),
                        }
                    }
                }
            }
            if open {
                self.dialogs.find = Some((text, as_hex));
            }
        }

        if let Some(mut at) = self.dialogs.place.take() {
            let mut open = true;
            let mut choose = false;
            egui::Window::new("Put a file at an address").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Address (hex)");
                    ui.add(egui::TextEdit::singleline(&mut at).desired_width(90.0).font(egui::TextStyle::Monospace));
                    if ui.button("From cursor").on_hover_text("Use the address selected in the Memory tab.").clicked() {
                        at = format!("{:06X}", self.hex.selection().0);
                    }
                });
                ui.weak("The file's bytes replace the bytes from that address on. The buffer keeps its size and nothing after the file moves.");
                if ui.button("Choose the file...").clicked() {
                    choose = true;
                }
            });
            let mut keep = open;
            if choose {
                match usize::from_str_radix(at.trim().trim_start_matches("0x"), 16).ok().filter(|&a| a < self.buffer.len()) {
                    Some(a) => {
                        self.place_target = Some(a);
                        self.open_dialog(FileAction::PlaceFile);
                        keep = false;
                    }
                    None => self.log(LogKind::Warn, format!("The address has to be a hex number below {:06X}, the size of the buffer.", self.buffer.len())),
                }
            }
            if keep {
                self.dialogs.place = Some(at);
            }
        }

        if let Some((mut val, mut from, mut to)) = self.dialogs.fill.take() {
            let mut open = true;
            let mut apply = false;
            egui::Window::new("Fill buffer").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                egui::Grid::new("fill").num_columns(2).show(ui, |ui| {
                    ui.label("Value (hex)");
                    ui.text_edit_singleline(&mut val);
                    ui.end_row();
                    ui.label("From (hex)");
                    ui.text_edit_singleline(&mut from);
                    ui.end_row();
                    ui.label("To (hex)");
                    ui.text_edit_singleline(&mut to);
                    ui.end_row();
                });
                if ui.button("Fill").clicked() {
                    apply = true;
                }
            });
            let mut keep = open;
            if apply {
                let p = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
                match (u8::from_str_radix(val.trim(), 16).ok(), p(&from), p(&to)) {
                    (Some(v), Some(a), Some(b)) if a <= b && b < self.buffer.len() => {
                        self.buffer[a..=b].iter_mut().for_each(|x| *x = v);
                        self.log(LogKind::Info, format!("Filled 0x{a:X}-0x{b:X} with {v:02X}."));
                        self.edited();
                        keep = false;
                    }
                    _ => self.log(LogKind::Warn, "Check the fill value and range."),
                }
            }
            if keep {
                self.dialogs.fill = Some((val, from, to));
            }
        }

        if let Some(mut regs) = self.dialogs.sreg.take() {
            let mut open = true;
            let mut write: Option<Vec<u8>> = None;
            let mut reread = false;
            regs.resize(3, 0);
            egui::Window::new("Status registers").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                let names: [[&str; 8]; 3] = [
                    ["BUSY", "WEL", "BP0", "BP1", "BP2", "BP3/TB", "BP4/SEC", "SRP0"],
                    ["SRP1", "QE", "S10", "LB1", "LB2", "LB3", "CMP", "SUS"],
                    ["S16", "S17", "WPS", "S19", "S20", "DRV0", "DRV1", "S23"],
                ];
                for (r, reg) in regs.iter_mut().enumerate() {
                    ui.label(RichText::new(format!("SR{} = {:02X}", r + 1, reg)).monospace().strong());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for bit in (0..8).rev() {
                            let mut on = *reg & (1 << bit) != 0;
                            if ui.toggle_value(&mut on, RichText::new(names[r][bit]).small()).on_hover_text(format!("bit {bit}")).changed() {
                                *reg ^= 1 << bit;
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
                ui.weak("Not every chip has all three registers; unknown bits read as their raw value.");
                ui.horizontal(|ui| {
                    if ui.button("Read again").clicked() {
                        reread = true;
                    }
                    if ui.button("Write SR1").clicked() {
                        write = Some(vec![regs[0]]);
                    }
                    if ui.button("Write SR1 + SR2").clicked() {
                        write = Some(vec![regs[0], regs[1]]);
                    }
                });
            });
            if open && !reread {
                self.dialogs.sreg = Some(regs);
            }
            if reread {
                self.do_action(JobKind::Status);
            }
            if let Some(w) = write {
                self.start(JobKind::Status, Job::WriteStatus(w));
            }
        }

        if let Some(crc) = self.dialogs.crc.clone() {
            let mut open = true;
            let len = self.buffer.len();
            egui::Window::new("CRC32").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(RichText::new(&crc).monospace().size(22.0).strong());
                ui.weak(format!("over {len} bytes of the buffer"));
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(crc.clone());
                }
            });
            if !open {
                self.dialogs.crc = None;
            }
        }

        self.checksum_window(ctx);
        self.transform_window(ctx);
        self.table_window(ctx);
        self.archive_window(ctx);

        if self.dialogs.on_board {
            let mut open = true;
            egui::Window::new("Reading a chip on its board").open(&mut open).collapsible(false).resizable(false).default_width(500.0).show(ctx, |ui| {
                ui.set_max_width(500.0);
                ui.label("A chip that is still soldered in shares its pins with the rest of the board. When readings change from one try to the next, or the chip does not answer, the board is usually getting in the way.");
                ui.add_space(4.0);
                for (title, text) in [
                    ("Power one side only.", "Either leave the board unpowered and let the programmer power the chip, or power the board and leave the programmer's power pin unconnected, with ground and the signal pins joined. Never feed both supplies at once."),
                    ("Keep the board's processor quiet.", "Powering the chip often wakes the processor next to it, which then talks over the programmer. Hold the processor in reset, usually by joining its reset pin to ground, while you read."),
                    ("Watch the supply.", "The programmer cannot power a whole board. If the rest of the board drags the voltage down, the chip gives garbage. Lifting the chip's power pin, or taking the chip off, is the sure fix."),
                    ("Check the voltage.", "A 1.8 V chip needs a 1.8 V adapter, on the board as much as in the socket."),
                    ("Keep wires short, then slow down.", "Long clip leads distort the signals. Options > Slow SPI clock helps for small reads; a lower I2C bus speed helps I2C chips."),
                    ("Read more than once.", "Options > Read the chip > 3 times combines several readings and lists the areas that were not the same each time. A dump with unstable areas is not to be trusted."),
                    ("Be careful with writes.", "Only write on the board once reads are stable, keep Verify after writing on, and keep the automatic backup."),
                ] {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(title).strong());
                        ui.label(text);
                    });
                    ui.add_space(2.0);
                }
            });
            if !open {
                self.dialogs.on_board = false;
            }
        }

        if self.dialogs.driver {
            let mut open = true;
            let presence = self.programmer;
            egui::Window::new("USB access").open(&mut open).collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new("How does this app reach the programmer?").strong());
                ui.label("It can talk to the CH341A in three ways; Options > USB access picks one, and Automatic tries them in this order:");
                ui.add_space(4.0);
                ui.label("1. The chip maker's Windows driver (CH341PAR), which Windows often installs by itself.");
                ui.label(
                    "2. Raw USB through WinUSB, the generic driver built into Windows. Assign WinUSB to the programmer once, for example with the free tool Zadig. Nothing else is needed.",
                );
                ui.label(
                    "3. Raw USB through libusb-1.0. Put libusb-1.0.dll next to this app (on Linux or macOS the system libusb is used). On Windows the programmer still needs the WinUSB or libusb driver.",
                );
                ui.add_space(4.0);
                ui.weak("The vendor's add-on library (CH341DLL.DLL) is never needed.");
                ui.add_space(6.0);
                let (c, t) = match presence {
                    Presence::VendorDriver => (GOOD, "Programmer found, using the chip maker's driver."),
                    Presence::RawUsb => (GOOD, "Programmer found as a plain USB device (WinUSB or libusb)."),
                    Presence::Absent => (WARN, "No programmer found right now: plug it in."),
                };
                icons::label(ui, Icon::Dot, c, RichText::new(t).color(c));
            });
            if !open {
                self.dialogs.driver = false;
            }
        }

        if self.dialogs.about {
            let mut open = true;
            let supported = self.db.chips.iter().filter(|c| c.supported()).count();
            let source = self.db.source.clone();
            let total = self.db.chips.len();
            egui::Window::new("About").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.heading("Burnish ChipFlash");
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);
                ui.label("Reads, writes, erases and verifies memory chips with a CH341A USB programmer.");
                ui.label("Supported: SPI flash (25xx), SPI EEPROM and F-RAM, I2C EEPROM (24xx), Microwire EEPROM (93xx).");
                ui.add_space(6.0);
                ui.weak(format!("Chip list: {source} ({total} chips, {supported} supported)"));
                ui.weak("Talks to the programmer through the chip maker's driver, WinUSB or libusb; no vendor DLL is needed.");
            });
            if !open {
                self.dialogs.about = false;
            }
        }
    }

    fn search_window(&mut self, ctx: &egui::Context) {
        if !self.search.open {
            return;
        }
        let mut open = true;
        let mut choose: Option<usize> = None;
        let mut close = false;
        let title = self.search.title.clone().unwrap_or_else(|| "Search chip".into());
        let db = &self.db;
        let search = &mut self.search;
        egui::Window::new(title)
            .id(egui::Id::NULL.with("search"))
            .open(&mut open)
            .default_size([680.0, 460.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    let r = ui.add(egui::TextEdit::singleline(&mut search.query).hint_text("e.g. 25q64, or 25q*1.8 for 1.8 V parts").desired_width(280.0));
                    if search.focus {
                        r.request_focus();
                        search.focus = false;
                    }
                    if r.changed() {
                        search.title = None;
                        search.results = db.search(&search.query);
                        search.selected = None;
                    }
                    ui.checkbox(&mut search.only_supported, "Supported only");
                });
                let list: Vec<usize> = search.results.iter().copied().filter(|&i| !search.only_supported || db.chips[i].supported()).collect();
                ui.weak(format!("Found: {} chips", list.len()));
                ui.separator();
                let row_h = 22.0;
                let avail = ui.available_height() - 44.0;
                egui::ScrollArea::vertical().max_height(avail.max(120.0)).auto_shrink([false, false]).show_rows(ui, row_h, list.len(), |ui, range| {
                    for &i in &list[range] {
                        let c = &db.chips[i];
                        let selected = search.selected == Some(i);
                        let w = ui.available_width();
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, row_h), egui::Sense::click());
                        let p = ui.painter();
                        if selected {
                            p.rect_filled(rect, 4.0, ACCENT.gamma_multiply(0.3));
                        } else if resp.hovered() {
                            p.rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                        }
                        let y = rect.center().y;
                        let x = rect.left() + 6.0;
                        let col = if c.supported() { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
                        let f = egui::FontId::proportional(13.5);
                        p.text(egui::pos2(x, y), egui::Align2::LEFT_CENTER, c.display_name(), f.clone(), col);
                        p.text(egui::pos2(x + 170.0, y), egui::Align2::LEFT_CENTER, &c.brand, f.clone(), col);
                        p.text(egui::pos2(x + 290.0, y), egui::Align2::LEFT_CENTER, c.family.label(), f.clone(), col);
                        p.text(egui::pos2(x + 440.0, y), egui::Align2::LEFT_CENTER, c.size_text(), f.clone(), col);
                        p.text(egui::pos2(x + 520.0, y), egui::Align2::LEFT_CENTER, c.vcc_text(), f.clone(), col);
                        if !c.supported() {
                            p.text(egui::pos2(rect.right() - 6.0, y), egui::Align2::RIGHT_CENTER, "not yet supported", egui::FontId::proportional(11.5), WARN.gamma_multiply(0.8));
                        }
                        if resp.clicked() {
                            search.selected = Some(i);
                        }
                        if resp.double_clicked() {
                            choose = Some(i);
                        }
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(search.selected.is_some(), egui::Button::new("Select")).clicked() {
                        choose = search.selected;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        if let Some(i) = choose {
            self.select_chip(i);
            close = true;
        }
        if !open || close {
            self.search.open = false;
        }
    }

    // ------------------------------------------------------------ compare

    /// The buffer was edited: what was worked out from it is out of date.
    fn edited(&mut self) {
        if let Some(c) = &mut self.compare {
            c.diff = None;
        }
    }

    /// Work out the differences again when the buffer is not the one they were made for.
    fn refresh_diff(&mut self) {
        let Some(c) = &mut self.compare else { return };
        let key = (buffer_fingerprint(&self.buffer), self.buffer.len());
        if !c.diff.as_ref().is_some_and(|d| (d.0, d.1) == key) {
            c.diff = Some((key.0, key.1, crate::compare::diff(&self.buffer, &c.data)));
            c.selected = None;
            c.rows = None;
        }
    }

    /// The Compare tab: the buffer next to a second dump, with what differs picked out.
    fn compare_view(&mut self, ui: &mut egui::Ui) {
        const KEEP_TIP: &str = "Remember the buffer as it is now. Then read the chip again, or edit, and this tab shows what changed.";
        let has_buffer = !self.buffer.is_empty();
        let mut action: Option<&str> = None;
        let mut to_memory: Option<usize> = None;
        self.refresh_diff();
        let dark = self.settings.dark;
        if let Some(state) = &mut self.compare {
            let CompareState { name, data, diff, selected, scroll_to, rows: shown_rows } = state;
            let Some((_, _, diff)) = diff.as_ref() else { return };
            let buffer = &self.buffer;
            let digits = if diff.lens.0.max(diff.lens.1) > 1 << 24 { 8 } else { 6 };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("The buffer compared with {name}")).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        action = Some("close");
                    }
                    if ui.add_enabled(has_buffer, egui::Button::new("Keep the buffer as it is now")).on_hover_text(KEEP_TIP).clicked() {
                        action = Some("keep");
                    }
                    if ui.button("Open another...").clicked() {
                        action = Some("open");
                    }
                });
            });
            let summary = if diff.bytes == 0 {
                format!("No differences in the {} bytes both hold.", diff.common)
            } else {
                format!(
                    "{} differ in {}: {} of the {} bytes both hold. Only the rows that differ are shown, with a row either side.",
                    if diff.bytes == 1 { "1 byte".to_string() } else { format!("{} bytes", diff.bytes) },
                    if diff.areas.len() == 1 { "1 area".to_string() } else { format!("{} areas", diff.areas.len()) },
                    match diff.bytes as f64 * 100.0 / diff.common.max(1) as f64 {
                        p if p < 0.01 => "less than 0.01%".to_string(),
                        p => format!("{p:.2}%"),
                    },
                    diff.common
                )
            };
            ui.label(summary);
            if diff.lens.0 != diff.lens.1 {
                ui.label(RichText::new(format!("The buffer holds {} bytes and {name} holds {}; the extra bytes of the longer one have nothing to be compared with.", diff.lens.0, diff.lens.1)).color(WARN));
            }
            let mut pick: Option<usize> = None;
            ui.horizontal(|ui| {
                let here = selected.map(|i| diff.areas[i].start);
                let before = match here {
                    Some(offset) => diff.last_before(offset),
                    None => None,
                };
                let after = match here {
                    Some(offset) => diff.next_after(offset),
                    None => (!diff.areas.is_empty()).then_some(0),
                };
                if ui.add_enabled(before.is_some(), egui::Button::new("Previous difference").small()).clicked() {
                    pick = before;
                }
                if ui.add_enabled(after.is_some(), egui::Button::new("Next difference").small()).clicked() {
                    pick = after;
                }
                if let Some(i) = *selected {
                    let a = &diff.areas[i];
                    ui.weak(format!("Area {} of {}: {:0digits$X}, {} bytes", i + 1, diff.areas.len(), a.start, a.len()));
                    if ui.add(egui::Button::new("Show in Memory").small()).clicked() {
                        to_memory = Some(a.start);
                    }
                }
            });
            ui.separator();
            egui::Panel::left("compare_areas").resizable(false).exact_size(170.0).show(ui, |ui| {
                ui.label(RichText::new("Differing areas").small().strong());
                let row = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().id_salt("compare_list").auto_shrink([false, false]).show_rows(ui, row, diff.areas.len(), |ui, rows| {
                    for i in rows {
                        let a = &diff.areas[i];
                        if ui.selectable_label(*selected == Some(i), RichText::new(format!("{:0digits$X}  {:>7}", a.start, a.len())).monospace()).on_hover_text("Offset and length in bytes").clicked() {
                            pick = Some(i);
                        }
                    }
                });
            });
            if let Some(i) = pick {
                *selected = Some(i);
                *scroll_to = Some(diff.areas[i].start);
            }

            let font = egui::FontId::monospace(13.0);
            let glyph = ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0'));
            // sixteen bytes a side when they fit, eight when the window is narrow
            let per_row = if ui.available_width() >= (digits + 2 + 16 * 6 + 4) as f32 * glyph { 16usize } else { 8 };
            let row_h = 18.0;
            if !shown_rows.as_ref().is_some_and(|r| r.0 == per_row) {
                let last_row = diff.common.div_ceil(per_row).saturating_sub(1);
                let mut list: Vec<usize> = Vec::new();
                for a in &diff.areas {
                    let from = (a.start / per_row).saturating_sub(1).max(list.last().map_or(0, |l| l + 1));
                    list.extend(from..=((a.end - 1) / per_row + 1).min(last_row));
                }
                *shown_rows = Some((per_row, list));
            }
            let Some((_, list)) = shown_rows.as_ref() else { return };
            let (normal, weak) = (ui.visuals().text_color(), ui.visuals().weak_text_color());
            let differing = diff_color(dark);
            let row_width = (digits + 2 + per_row * 6 + 3) as f32 * glyph;
            ui.label(RichText::new(format!("{:<w$}{:<side$}   {}", "Offset", "Buffer", name, w = digits + 2, side = per_row * 3)).font(font.clone()).color(weak));
            let mut area = egui::ScrollArea::both().id_salt("compare_rows").auto_shrink([false, false]);
            if let Some(offset) = scroll_to.take() {
                let at = list.partition_point(|&r| r < offset / per_row).saturating_sub(1);
                area = area.vertical_scroll_offset(at as f32 * (row_h + ui.spacing().item_spacing.y));
            }
            area.show_rows(ui, row_h, list.len(), |ui, range| {
                for index in range {
                    let row = list[index];
                    let start = row * per_row;
                    let format = |color: Color32| egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
                    let mut job = egui::text::LayoutJob::default();
                    job.append(&format!("{start:0digits$X}  "), 0.0, format(weak));
                    for (side, bytes) in [buffer.as_slice(), data.as_slice()].into_iter().enumerate() {
                        if side == 1 {
                            job.append(" | ", 0.0, format(weak));
                        }
                        for i in start..start + per_row {
                            match bytes.get(i) {
                                Some(b) => {
                                    let differs = i >= diff.common || buffer[i] != data[i];
                                    job.append(&format!("{b:02X} "), 0.0, format(if differs { differing } else if *b == 0xFF { weak } else { normal }));
                                }
                                None => job.append("   ", 0.0, format(weak)),
                            }
                        }
                    }
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_width.max(ui.available_width()), row_h), egui::Sense::click());
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(egui::pos2(rect.left(), rect.top() + 1.0), galley, normal);
                    if index > 0 && list[index - 1] + 1 != row {
                        // a line where rows that do not differ were left out
                        let y = rect.top() - ui.spacing().item_spacing.y / 2.0;
                        ui.painter().line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.left() + row_width, y)], Stroke::new(1.0, weak.gamma_multiply(0.5)));
                    }
                    if resp.on_hover_text("Click to show this row in Memory").clicked() {
                        to_memory = Some(start);
                    }
                }
            });
        } else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.25);
                ui.label(RichText::new("Nothing to compare yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Compare the buffer with a second dump to see what a setting, an update or an edit changed.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 430.0).max(0.0) / 2.0);
                    if ui.add_enabled(has_buffer, egui::Button::new("Open a dump to compare...")).clicked() {
                        action = Some("open");
                    }
                    if ui.add_enabled(has_buffer, egui::Button::new("Keep the buffer as it is now")).on_hover_text(KEEP_TIP).clicked() {
                        action = Some("keep");
                    }
                });
            });
        }
        match action {
            Some("open") => self.open_dialog(FileAction::CompareOpen),
            Some("keep") => {
                self.compare = Some(CompareState { name: "the copy kept earlier".into(), data: self.buffer.clone(), diff: None, selected: None, scroll_to: None, rows: None });
                self.log(LogKind::Info, "The buffer as it is now was kept for comparison. Read the chip again or edit, and the Compare tab shows what changed.");
            }
            Some("close") => self.compare = None,
            _ => {}
        }
        if let Some(offset) = to_memory {
            self.hex.goto(offset.min(self.buffer.len().saturating_sub(1)));
            self.tab = Tab::Memory;
        }
    }

    // ------------------------------------------------------------ notes

    fn add_note(&mut self, offset: usize, len: usize, name: String) {
        let color = self.notes.len() % crate::notes::COLORS.len();
        self.notes.push(crate::notes::Note { offset, len: len.max(1), name, color, text: String::new() });
        self.notes.sort_by_key(|n| n.offset);
        self.notes_changed();
        self.tab = Tab::Notes;
    }

    /// Keep the notes file next to the dump in step with the notes.
    fn notes_changed(&mut self) {
        if let Some(path) = self.file_name.clone() {
            if let Err(e) = crate::notes::save(&path, &self.notes) {
                self.log(LogKind::Error, e);
            }
        }
    }

    /// The Notes tab: named, coloured areas of the buffer with free text.
    fn notes_view(&mut self, ui: &mut egui::Ui) {
        if self.buffer.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                ui.label(RichText::new("Nothing to make notes on yet").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("Read a chip or open a file, then name the areas you work out and write down what they are.");
            });
            return;
        }
        let (a, b) = self.hex.selection();
        let mut add: Option<(usize, usize)> = None;
        ui.horizontal(|ui| {
            if ui.button("Note the selection").on_hover_text(format!("Add a note for {a:06X}-{b:06X}, the bytes selected in the Memory tab.")).clicked() {
                add = Some((a, b - a + 1));
            }
            if ui.button("Bookmark the cursor").on_hover_text(format!("Add a one-byte note at {:06X}.", self.hex.cursor)).clicked() {
                add = Some((self.hex.cursor, 1));
            }
            match self.file_name.as_ref().and_then(|p| p.file_name()) {
                Some(name) => ui.weak(format!("Saved next to the dump as {}.notes.txt", name.to_string_lossy())),
                None => ui.weak("Save the buffer to a file and these notes are saved next to it."),
            };
        });
        ui.separator();
        if self.notes.is_empty() {
            ui.add_space(6.0);
            ui.weak("No notes yet. Select bytes in the Memory tab and press Note the selection, or use More > Add a note in the Map tab. Noted areas are shown in their colour in the Memory tab.");
        }
        let mut changed = false;
        let mut delete: Option<usize> = None;
        let mut jump: Option<(usize, usize)> = None;
        let digits = if self.buffer.len() > 1 << 24 { 8 } else { 6 };
        let weak = ui.visuals().weak_text_color();
        let field_h = ui.spacing().interact_size.y;
        let note_w = (ui.available_width() - 470.0).max(180.0);
        let notes = &mut self.notes;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if notes.is_empty() {
                return;
            }
            egui::Grid::new("notes_grid").num_columns(6).striped(true).spacing([12.0, 5.0]).show(ui, |ui| {
                for h in ["", "Offset", "Size", "Name", "Note", ""] {
                    ui.label(RichText::new(h).small().strong().color(weak));
                }
                ui.end_row();
                for (i, n) in notes.iter_mut().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                    ui.painter().rect_filled(rect, 3.0, note_color(n.color));
                    if resp.on_hover_text(format!("{}. Click for the next colour.", crate::notes::COLORS[n.color.min(crate::notes::COLORS.len() - 1)].0)).clicked() {
                        n.color = (n.color + 1) % crate::notes::COLORS.len();
                        changed = true;
                    }
                    if ui.link(RichText::new(format!("{:0digits$X}", n.offset)).monospace()).on_hover_text("Show in Memory").clicked() {
                        jump = Some((n.offset, n.len));
                    }
                    ui.label(if n.len == 1 { "bookmark".to_string() } else { chipdb::human_size_approx(n.len as u64) });
                    changed |= ui.add_sized([170.0, field_h], egui::TextEdit::singleline(&mut n.name).hint_text("name")).changed();
                    changed |= ui.add_sized([note_w, field_h], egui::TextEdit::singleline(&mut n.text).hint_text("what this is, what you found out")).changed();
                    if ui.small_button("Delete").clicked() {
                        delete = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = delete {
            self.notes.remove(i);
            changed = true;
        }
        if changed {
            self.notes_changed();
        }
        if let Some((offset, len)) = add {
            self.add_note(offset, len, String::new());
        }
        if let Some((offset, len)) = jump {
            let last = self.buffer.len() - 1;
            self.hex.select(offset.min(last), (offset + len - 1).min(last));
            self.tab = Tab::Memory;
        }
    }

    // ------------------------------------------------------------ checksums

    /// Open the checksum helper for a range of the buffer, end exclusive.
    fn open_checksums(&mut self, range: (usize, usize)) {
        self.dialogs.checksum = Some(ChecksumState { from: format!("{:06X}", range.0), to: format!("{:06X}", range.1.saturating_sub(1)), ..ChecksumState::default() });
        // large ranges take a moment, so those wait for the button
        if range.1 - range.0 <= 1 << 20 {
            self.run_checksums(true);
        }
    }

    /// Work out the checksums of the typed range. `search` also looks for
    /// where they are stored; without it, places found earlier are kept.
    fn run_checksums(&mut self, search: bool) {
        let Some(state) = &mut self.dialogs.checksum else { return };
        let parse = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
        match (parse(&state.from), parse(&state.to)) {
            (Some(a), Some(b)) if a <= b && b < self.buffer.len() => {
                let range = a..b + 1;
                state.values = crate::checksum::Algo::ALL.iter().map(|&algo| (algo, algo.compute(&self.buffer[range.clone()]))).collect();
                if search || state.range != Some((a, b + 1)) {
                    state.hits = crate::checksum::find(&self.buffer, range);
                }
                state.range = Some((a, b + 1));
            }
            _ => {
                state.range = None;
                state.values.clear();
                state.hits.clear();
                self.log(LogKind::Warn, "Check the range: both ends are hex addresses inside the buffer, the first no larger than the second.");
            }
        }
    }

    fn checksum_window(&mut self, ctx: &egui::Context) {
        let Some(state) = &mut self.dialogs.checksum else { return };
        let buffer = &self.buffer;
        let mut open = true;
        let mut run: Option<bool> = None;
        let mut use_selection = false;
        let mut jump: Option<crate::checksum::Hit> = None;
        let mut update: Option<crate::checksum::Hit> = None;
        egui::Window::new("Checksums").open(&mut open).collapsible(false).resizable(false).default_width(480.0).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.horizontal(|ui| {
                ui.label("From");
                ui.add(egui::TextEdit::singleline(&mut state.from).font(egui::TextStyle::Monospace).desired_width(72.0));
                ui.label("to");
                ui.add(egui::TextEdit::singleline(&mut state.to).font(egui::TextStyle::Monospace).desired_width(72.0));
                ui.weak("hex, both included");
            });
            ui.horizontal(|ui| {
                if ui.button("Calculate and search").on_hover_text("Work out the checksums of this range and look for them in the buffer.").clicked() {
                    run = Some(true);
                }
                if ui.button("Use the selection").on_hover_text("Take the range selected in the Memory tab.").clicked() {
                    use_selection = true;
                }
            });
            let Some((a, b)) = state.range else {
                ui.weak("Calculate first. Do it before you edit: the stored checksum can only be found while it still matches.");
                return;
            };
            ui.separator();
            ui.label(RichText::new(format!("Checksums of {a:06X}-{:06X} ({} bytes)", b - 1, b - a)).strong());
            egui::Grid::new("checksum_values").num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
                for pair in state.values.chunks(2) {
                    for (algo, value) in pair {
                        ui.label(algo.label());
                        ui.label(RichText::new(format!("{value:0w$X}", w = algo.width() * 2)).monospace());
                    }
                    ui.end_row();
                }
            });
            ui.separator();
            if state.hits.is_empty() {
                ui.label("None of these values is stored in the buffer outside the range.");
                ui.weak("The checksum may cover a different range, be of a kind not tried here, or sit inside the range itself. Two-byte values are only looked for within 64 bytes of the range, since they turn up by chance elsewhere.");
                return;
            }
            ui.label(RichText::new("Stored in the buffer").strong());
            egui::ScrollArea::vertical().max_height(170.0).show(ui, |ui| {
                for hit in &state.hits {
                    let now = state.values.iter().find(|v| v.0 == hit.algo).map(|v| v.1);
                    let stored = crate::checksum::stored(buffer, hit);
                    let w = hit.algo.width() * 2;
                    ui.horizontal(|ui| {
                        if ui.link(RichText::new(format!("{:06X}", hit.at)).monospace()).on_hover_text("Show in Memory").clicked() {
                            jump = Some(*hit);
                        }
                        ui.label(format!("{}, {} byte first", hit.algo.label(), if hit.big_endian { "high" } else { "low" }));
                        match (stored, now) {
                            (Some(s), Some(n)) if s == n => {
                                ui.label(RichText::new("matches").color(GOOD));
                            }
                            (Some(s), Some(n)) => {
                                ui.label(RichText::new(format!("holds {s:0w$X}, the range now gives {n:0w$X}")).color(WARN));
                                if ui.small_button("Update").on_hover_text("Write the new value here, in the buffer.").clicked() {
                                    update = Some(*hit);
                                }
                            }
                            _ => {}
                        }
                    });
                }
            });
            if ui.button("Recalculate").on_hover_text("Work the checksums out again after an edit, keeping the places found.").clicked() {
                run = Some(false);
            }
            ui.weak("After an edit, press Recalculate: a stored value that no longer matches gets an Update button.");
        });
        if use_selection {
            let (a, b) = self.hex.selection();
            state.from = format!("{a:06X}");
            state.to = format!("{b:06X}");
            run = Some(true);
        }
        let range = state.range;
        if !open {
            self.dialogs.checksum = None;
            return;
        }
        if let (Some(hit), Some((a, b))) = (update, range) {
            if crate::checksum::update(&mut self.buffer, &hit, a..b) {
                self.log(LogKind::Good, format!("The {} at {:06X} now matches {a:06X}-{:06X}. The chip is not changed until you write.", hit.algo.label(), hit.at, b - 1));
                self.edited();
                run = Some(false);
            }
        }
        if let Some(search) = run {
            self.run_checksums(search);
        }
        if let Some(hit) = jump {
            self.hex.select(hit.at, hit.at + hit.algo.width() - 1);
            self.tab = Tab::Memory;
        }
    }

    // ------------------------------------------------------------ transform

    fn open_transform(&mut self) {
        let (a, b) = self.hex.selection();
        let (a, b) = if b > a { (a, b) } else { (0, self.buffer.len().saturating_sub(1)) };
        self.dialogs.transform = Some(TransformState { from: format!("{a:06X}"), to: format!("{b:06X}"), ..TransformState::default() });
    }

    /// Apply the typed steps to the typed range.
    fn run_transform(&mut self) {
        let Some(state) = &mut self.dialogs.transform else { return };
        let parse = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
        state.result = Some(match (parse(&state.from), parse(&state.to)) {
            (Some(a), Some(b)) if a <= b && b < self.buffer.len() => crate::transform::parse_all(state.steps.lines())
                .and_then(|steps| crate::transform::apply(&steps, self.buffer[a..=b].to_vec()))
                .map(|data| (format!("{a:06X}-{b:06X}"), data)),
            _ => Err("Check the range: both ends are hex addresses inside the buffer, the first no larger than the second.".into()),
        });
    }

    fn transform_window(&mut self, ctx: &egui::Context) {
        let Some(state) = &mut self.dialogs.transform else { return };
        let mut open = true;
        let (mut run, mut use_selection, mut save, mut adopt) = (false, false, false, false);
        egui::Window::new("Transform a range").open(&mut open).collapsible(false).resizable(false).default_width(520.0).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.horizontal(|ui| {
                ui.label("From");
                ui.add(egui::TextEdit::singleline(&mut state.from).font(egui::TextStyle::Monospace).desired_width(72.0));
                ui.label("to");
                ui.add(egui::TextEdit::singleline(&mut state.to).font(egui::TextStyle::Monospace).desired_width(72.0));
                ui.weak("hex, both included");
                if ui.button("Use the selection").on_hover_text("Take the range selected in the Memory tab.").clicked() {
                    use_selection = true;
                }
            });
            ui.label("Steps, one per line, applied from the top:");
            ui.add(egui::TextEdit::multiline(&mut state.steps).font(egui::TextStyle::Monospace).desired_rows(4).desired_width(f32::INFINITY).hint_text("xor 5A\nunrle packbits"));
            ui.label(RichText::new(format!("Steps: {}.", crate::transform::HELP)).small().weak());
            if ui.button("Apply").on_hover_text("Work out the result. The buffer is not changed.").clicked() {
                run = true;
            }
            match &state.result {
                None => {}
                Some(Err(e)) => {
                    ui.separator();
                    ui.label(RichText::new(e).color(WARN));
                }
                Some(Ok((range, data))) => {
                    ui.separator();
                    ui.label(RichText::new(format!("{range} gives {} bytes. They start:", data.len())).strong());
                    for (i, row) in data[..data.len().min(128)].chunks(16).enumerate() {
                        let hex: Vec<String> = row.iter().map(|b| format!("{b:02X}")).collect();
                        let text: String = row.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect();
                        ui.label(RichText::new(format!("{:06X}  {:<47}  {text}", i * 16, hex.join(" "))).monospace().size(11.5));
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!data.is_empty(), egui::Button::new("Save result...")).clicked() {
                            save = true;
                        }
                        if ui.add_enabled(!data.is_empty(), egui::Button::new("Open result as the buffer")).on_hover_text("Replace the buffer with the result, to look at it in the Map, Strings and Pixels tabs. Save the buffer first if it holds changes you want to keep.").clicked() {
                            adopt = true;
                        }
                    });
                }
            }
        });
        if use_selection {
            let (a, b) = self.hex.selection();
            state.from = format!("{a:06X}");
            state.to = format!("{b:06X}");
        }
        let result = state.result.as_ref().and_then(|r| r.as_ref().ok()).filter(|_| save || adopt).cloned();
        if !open {
            self.dialogs.transform = None;
        }
        if run {
            self.run_transform();
        }
        match result {
            Some((range, data)) if save => self.save_bytes(data, format!("transformed_{range}.bin"), format!("the result of transforming {range}")),
            Some((range, data)) => {
                self.log(LogKind::Info, format!("The buffer now holds the {} bytes made from {range}. It has no file; open the earlier file again to return to it.", data.len()));
                self.buffer = data;
                self.file_name = None;
                self.notes.clear();
                self.hex.goto(0);
                self.edited();
                self.dialogs.transform = None;
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ table rows

    /// Read the archive of a map region and open the Archive window on it.
    fn open_archive(&mut self, index: usize) {
        let Some(region) = self.fwmap.as_ref().and_then(|s| s.map.regions.get(index)).cloned() else { return };
        let offset = region.offset;
        let Some(body) = self.buffer.get(offset..) else { return };
        match crate::archive::list(body) {
            Ok(listing) => {
                let noun = listing.format.noun();
                match &listing.problem {
                    None => self.log(LogKind::Good, format!("The {noun} at {offset:06X} holds {} files and folders.", listing.entries.len())),
                    Some(problem) => self.log(LogKind::Warn, format!("The {noun} at {offset:06X} is cut off or damaged ({problem}); the {} files that could be read are listed.", listing.entries.len())),
                }
                self.dialogs.archive = Some(ArchiveView { offset, noun, plain: listing.plain(), fingerprint: buffer_fingerprint(&self.buffer), problem: listing.problem, entries: listing.entries, filter: String::new() });
            }
            Err(e) => self.log(LogKind::Error, format!("The item at {offset:06X} could not be read: {e}.")),
        }
    }

    /// The Archive window: the files inside one archive or file system, with a
    /// filter and a button to save each file.
    fn archive_window(&mut self, ctx: &egui::Context) {
        // The list describes the buffer it was read from. Once the buffer is
        // another one, its offsets would point at the wrong bytes.
        if self.dialogs.archive.as_ref().is_some_and(|v| v.fingerprint != buffer_fingerprint(&self.buffer)) {
            self.dialogs.archive = None;
            self.log(LogKind::Info, "The buffer changed, so the list of files was closed. Open it again from the Map tab.");
        }
        let Some(view) = &mut self.dialogs.archive else { return };
        let offset = view.offset;
        let (noun, plain) = (view.noun, view.plain);
        let mut open = true;
        let mut save: Option<usize> = None;
        let mut jump: Option<(usize, usize)> = None;
        egui::Window::new(format!("Files in the {noun} at {offset:06X}")).id(egui::Id::unique("archive_files")).open(&mut open).collapsible(false).default_size([680.0, 420.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.add(egui::TextEdit::singleline(&mut view.filter).hint_text("name contains").desired_width(220.0));
                if ui.add_enabled(!view.filter.is_empty(), egui::Button::new("Clear").small()).clicked() {
                    view.filter.clear();
                }
            });
            let needle = view.filter.to_ascii_lowercase();
            let shown: Vec<(usize, &crate::archive::Entry)> = view.entries.iter().enumerate().filter(|(_, e)| needle.is_empty() || e.name.to_ascii_lowercase().contains(&needle)).collect();
            let hint = if plain { "Click a name to show the file in Memory." } else { "The files are packed, so Memory shows where a file's packed data begins, not its contents." };
            ui.weak(format!("{} of {} files. {hint}", shown.len(), view.entries.len()));
            if let Some(problem) = &view.problem {
                ui.colored_label(WARN, format!("The {noun} is cut off or damaged ({problem}). These are the files that could be read."));
            }
            ui.separator();
            let mono = |s: String| RichText::new(s).monospace().size(11.5);
            let height = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, height, shown.len(), |ui, range| {
                egui::Grid::new("archive_grid").num_columns(5).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (i, e) in &shown[range] {
                        ui.label(mono(format!("{:04o}", e.mode)));
                        ui.label(mono(chipdb::human_size_approx(e.size as u64)));
                        ui.label(RichText::new(e.kind.label()).small().color(ui.visuals().weak_text_color()));
                        if !plain && e.data == 0 {
                            ui.label(mono(e.name.clone()));
                        } else if ui.link(mono(e.name.clone())).clicked() {
                            jump = Some((offset + e.data, if plain { e.size } else { 1 }));
                        }
                        if e.kind == crate::archive::EntryKind::File && e.size > 0 {
                            if ui.button("Save...").clicked() {
                                save = Some(*i);
                            }
                        } else {
                            ui.label("");
                        }
                        ui.end_row();
                    }
                });
            });
        });
        let picked = save.and_then(|i| self.dialogs.archive.as_ref().and_then(|v| v.entries.get(i).cloned()).map(|e| (self.dialogs.archive.as_ref().unwrap().offset, e)));
        if !open {
            self.dialogs.archive = None;
        }
        if let Some((base, entry)) = picked {
            // an edit too small to change the fingerprint may still have moved things:
            // save only what the archive, read again now, still says is this file
            let body = self.buffer.get(base..).unwrap_or(&[]);
            match crate::archive::list(body).ok().filter(|l| l.entries.contains(&entry)).map(|l| l.read(body, &entry).map(|bytes| bytes.into_owned())) {
                None => {
                    self.dialogs.archive = None;
                    self.log(LogKind::Warn, format!("The {noun} is no longer the one that was listed, so nothing was saved. Open the list again from the Map tab."));
                }
                Some(Ok(bytes)) => {
                    let name = entry.name.rsplit(['/', '\\']).next().unwrap_or("file").to_string();
                    self.save_bytes(bytes, name, format!("\"{}\" from the {noun} at {base:06X}", entry.name));
                }
                Some(Err(e)) => self.log(LogKind::Error, format!("\"{}\" could not be read: {e}.", entry.name)),
            }
        }
        if let Some((at, len)) = jump.filter(|j| j.0 < self.buffer.len()) {
            self.hex.select(at, (at + len.max(1) - 1).min(self.buffer.len() - 1));
            self.tab = Tab::Memory;
        }
    }

    /// The rows of one offset table of the firmware map.
    fn table_window(&mut self, ctx: &egui::Context) {
        let Some(offset) = self.dialogs.table else { return };
        let Some((map, table)) = self.fwmap.as_ref().and_then(|s| s.map.tables.iter().find(|t| t.offset == offset).map(|t| (&s.map, t))) else {
            self.dialogs.table = None;
            return;
        };
        let mut open = true;
        let mut jump: Option<(usize, usize)> = None;
        egui::Window::new(format!("Rows of the table at {offset:06X}")).id(egui::Id::unique("table_rows")).open(&mut open).collapsible(false).default_size([640.0, 380.0]).show(ctx, |ui| {
            let names = match table.names {
                Some(how) => format!("names {how}"),
                None => "no names found".to_string(),
            };
            ui.label(format!("{} rows of {} bytes, offsets counted from {:06X}; {names}.", table.rows.len(), table.stride, table.base));
            ui.weak("Names and sizes are worked out from the shape of the rows, so take them as a guess. Click an address to show the entry in Memory.");
            ui.separator();
            let mono = |s: String| RichText::new(s).monospace().size(11.5);
            ui.label(mono(format!("{:>5}  {:<6}  {:<6}  {:>9}  {:<26}  {}", "row", "row at", "points", "size", "name", "what is there")).weak());
            let height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, height, table.rows.len(), |ui, range| {
                for (i, row) in table.rows.iter().enumerate().skip(range.start).take(range.len()) {
                    let there = map.regions.iter().find(|r| r.offset == row.target && r.kind != crate::layout::ENTRY).map_or("", |r| r.kind);
                    let size = row.size.map(|n| n.to_string()).unwrap_or_else(|| "-".into());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(mono(format!("{i:>5}  {:06X}  ", row.at)));
                        if ui.link(mono(format!("{:06X}", row.target))).clicked() {
                            jump = Some((row.target, row.size.unwrap_or(1)));
                        }
                        ui.label(mono(format!("  {size:>9}  {:<26}  {there}", row.name.as_deref().unwrap_or("-"))));
                    });
                }
            });
        });
        if !open {
            self.dialogs.table = None;
        }
        if let Some((at, len)) = jump.filter(|j| j.0 < self.buffer.len()) {
            self.hex.select(at, (at + len.max(1) - 1).min(self.buffer.len() - 1));
            self.tab = Tab::Memory;
        }
    }

    // ------------------------------------------------------------ replace

    /// Put a file's contents in the buffer in place of the map item chosen earlier.
    fn replace_region(&mut self, path: &std::path::Path) {
        let Some((offset, room, kind)) = self.replace_target.take() else { return };
        let data = match crate::fileio::load(path) {
            Ok(d) if d.is_empty() => {
                self.log(LogKind::Error, "That file is empty. Nothing was changed.");
                return;
            }
            Ok(d) => d,
            Err(e) => {
                self.log(LogKind::Error, e);
                return;
            }
        };
        let end = offset + data.len();
        let room = room.min(self.buffer.len().saturating_sub(offset));
        if end > self.buffer.len() {
            self.log(LogKind::Error, format!("The file does not fit: placed at {offset:06X} it would run {} bytes past the end of the buffer. Nothing was changed.", end - self.buffer.len()));
            return;
        }
        if data.len() > room {
            let spill = &self.buffer[offset + room..end];
            if !(spill.iter().all(|&b| b == 0xFF) || spill.iter().all(|&b| b == 0x00)) {
                self.log(LogKind::Error, format!("The file is {} bytes, but the {kind} at {offset:06X} has room for {room} and what follows it is not empty. Nothing was changed.", data.len()));
                return;
            }
            self.log(LogKind::Warn, format!("The file is larger than the {kind} it replaces, so it also takes {} bytes of the empty space after it.", data.len() - room));
        }
        self.buffer[offset..end].copy_from_slice(&data);
        let left = room.saturating_sub(data.len());
        if left > 0 {
            self.buffer[end..offset + room].fill(0xFF);
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.log(
            LogKind::Good,
            format!(
                "Replaced the {kind} at {offset:06X} with {name} ({} bytes){}. If a checksum covers it, Buffer > Checksums can bring that up to date. The chip is not changed until you write.",
                data.len(),
                if left > 0 { format!(", and filled the {left} bytes left over with FF") } else { String::new() }
            ),
        );
        self.fwmap = None;
        self.edited();
        self.hex.goto(offset);
    }

    /// Copy a file's bytes over the buffer at the address chosen in the dialog.
    fn place_file(&mut self, path: &std::path::Path) {
        let Some(offset) = self.place_target.take() else { return };
        let data = match crate::fileio::load(path) {
            Ok(d) => d,
            Err(e) => {
                self.log(LogKind::Error, e);
                return;
            }
        };
        match crate::codec::place(&mut self.buffer, offset, &data) {
            Ok(changed) => {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let end = offset + data.len() - 1;
                self.log(
                    LogKind::Good,
                    format!(
                        "Put {name} ({} bytes) at {offset:06X}-{end:06X}; {changed} bytes changed. If a checksum covers them, Buffer > Checksums can bring that up to date. The chip is not changed until you write.",
                        data.len()
                    ),
                );
                self.fwmap = None;
                self.edited();
                self.hex.select(offset, end);
                self.tab = Tab::Memory;
            }
            Err(e) => self.log(LogKind::Error, e),
        }
    }

    // ------------------------------------------------------------ notebook

    fn open_notebook(&mut self, dir: &std::path::Path, announce: bool) {
        match crate::notebook::Notebook::open(dir) {
            Ok(book) => {
                if announce {
                    self.log(LogKind::Good, format!("Board notebook opened: {}", dir.display()));
                }
                let files = book.files();
                self.notebook = Some(NotebookState { book, files, save_reads: true });
            }
            Err(e) => self.log(LogKind::Error, e),
        }
    }

    /// Save the buffer into the notebook's folder under a dated name.
    fn save_to_notebook(&mut self) {
        let Some(state) = &mut self.notebook else { return };
        let chip = self.chip.map(|i| self.db.chips[i].display_name().to_string()).unwrap_or_default();
        let saved = state.book.save_dump(&chip, &self.buffer, std::time::SystemTime::now());
        state.files = state.book.files();
        match saved {
            Ok(path) => {
                self.log(LogKind::Good, format!("Saved the buffer to the notebook as {}", path.display()));
                self.file_name = Some(path);
                self.notes_changed();
            }
            Err(e) => self.log(LogKind::Error, e),
        }
    }

    /// The Notebook tab: one folder per device, with notes, a chip list and its files.
    fn notebook_view(&mut self, ui: &mut egui::Ui) {
        let has_buffer = !self.buffer.is_empty();
        let chip_name = self.chip.map(|i| self.db.chips[i].display_name().to_string());
        let mut action: Option<&str> = None;
        let mut open_entry: Option<crate::notebook::Entry> = None;
        let Some(state) = &mut self.notebook else {
            let mut choose = false;
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.25);
                ui.label(RichText::new("No board notebook open").size(20.0).strong());
                ui.add_space(4.0);
                ui.weak("A notebook is a folder for one device: its dumps, your notes, the chips on its board, and any photos you put there.");
                ui.add_space(10.0);
                if ui.button("Choose a folder...").clicked() {
                    choose = true;
                }
            });
            if choose {
                self.open_dialog(FileAction::NotebookFolder);
            }
            return;
        };
        let mut changed = false;
        let weak = ui.visuals().weak_text_color();
        ui.horizontal(|ui| {
            ui.label(RichText::new(state.book.name()).size(18.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    action = Some("close");
                }
                if ui.button("Switch...").on_hover_text("Open the notebook in another folder.").clicked() {
                    action = Some("switch");
                }
                if ui.button("Open folder").clicked() {
                    action = Some("folder");
                }
                ui.add(egui::Label::new(RichText::new(state.book.dir.display().to_string()).small().color(weak)).truncate());
            });
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(has_buffer, egui::Button::new("Save the buffer here")).on_hover_text("Save the buffer into this folder under a dated name.").clicked() {
                action = Some("save");
            }
            ui.checkbox(&mut state.save_reads, "Save every chip read here").on_hover_text("Each time a chip is read, the dump is also saved into this folder.");
        });
        ui.separator();
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            ui.label(RichText::new("Notes").strong());
            egui::ScrollArea::vertical().id_salt("notebook_notes").auto_shrink([false, false]).show(ui, |ui| {
                changed |= ui
                    .add(egui::TextEdit::multiline(&mut state.book.notes).desired_width(f32::INFINITY).desired_rows(16).hint_text("Pin map, test points, serial settings, what you tried and what happened..."))
                    .changed();
            });
            let ui = &mut cols[1];
            ui.label(RichText::new("Chips on the board").strong());
            let field_h = ui.spacing().interact_size.y;
            let chip_notes_w = (ui.available_width() - 270.0).max(110.0);
            let mut remove: Option<usize> = None;
            egui::Grid::new("notebook_chips").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
                for h in ["Where", "Part", "Notes", ""] {
                    ui.label(RichText::new(h).small().strong().color(weak));
                }
                ui.end_row();
                for (i, chip) in state.book.chips.iter_mut().enumerate() {
                    changed |= ui.add_sized([50.0, field_h], egui::TextEdit::singleline(&mut chip.place).hint_text("U4")).changed();
                    changed |= ui.add_sized([120.0, field_h], egui::TextEdit::singleline(&mut chip.part).hint_text("marking")).changed();
                    changed |= ui.add_sized([chip_notes_w, field_h], egui::TextEdit::singleline(&mut chip.notes)).changed();
                    if ui.small_button("Remove").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                state.book.chips.remove(i);
                changed = true;
            }
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Add a chip").small()).clicked() {
                    state.book.chips.push(crate::notebook::ChipRow::default());
                    changed = true;
                }
                if let Some(name) = &chip_name {
                    if ui.add(egui::Button::new("Add the selected chip").small()).on_hover_text(name).clicked() {
                        state.book.chips.push(crate::notebook::ChipRow { part: name.clone(), ..Default::default() });
                        changed = true;
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Files").strong());
                if ui.small_button("Refresh").clicked() {
                    action = Some("refresh");
                }
            });
            egui::ScrollArea::vertical().id_salt("notebook_files").auto_shrink([false, false]).show(ui, |ui| {
                if state.files.is_empty() {
                    ui.weak("No files yet. Dumps saved here, and photos or documents you copy into the folder, are listed.");
                }
                for entry in &state.files {
                    ui.horizontal(|ui| {
                        let tip = if entry.kind == crate::notebook::FileKind::Dump { "Open in the buffer" } else { "Open with the system's program for it" };
                        if ui.link(&entry.name).on_hover_text(tip).clicked() {
                            open_entry = Some(entry.clone());
                        }
                        ui.weak(chipdb::human_size_approx(entry.size));
                    });
                }
            });
        });
        let dir = state.book.dir.clone();
        let mut problem = if changed { state.book.save().err() } else { None };
        match action {
            Some("refresh") => state.files = state.book.files(),
            Some("close") => self.notebook = None,
            Some("switch") => self.open_dialog(FileAction::NotebookFolder),
            Some("folder") => problem = platform::open_folder(&dir).err().or(problem),
            Some("save") => self.save_to_notebook(),
            _ => {}
        }
        if let Some(entry) = open_entry {
            let path = dir.join(&entry.name);
            if entry.kind == crate::notebook::FileKind::Dump {
                self.open_file(path);
                self.tab = Tab::Memory;
            } else {
                problem = platform::open_folder(&path).err().or(problem);
            }
        }
        if let Some(e) = problem {
            self.log(LogKind::Error, e);
        }
    }

    fn probe_programmer(&mut self) {
        let due = self.last_probe.map(|t| t.elapsed().as_secs_f32() > 2.0).unwrap_or(true);
        if due && !self.busy() {
            self.last_probe = Some(Instant::now());
            let now = ch341::presence();
            let found = now != Presence::Absent;
            let changed = found != (self.programmer != Presence::Absent);
            self.programmer = now;
            if changed {
                if self.frame_count > 0 {
                    if found {
                        self.log(LogKind::Good, "Programmer connected.");
                    } else {
                        self.log(LogKind::Warn, "Programmer disconnected.");
                    }
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let sc = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        // Copy and select-all belong to text fields unless the hex view has the focus.
        let hex_focused = self.hex.focused;
        let (open, save, copy, find, goto, all) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(Key::O)),
                i.consume_shortcut(&sc(Key::S)),
                hex_focused && i.consume_shortcut(&sc(Key::C)),
                i.consume_shortcut(&sc(Key::F)),
                i.consume_shortcut(&sc(Key::G)),
                hex_focused && i.consume_shortcut(&sc(Key::A)),
            )
        });
        if open {
            self.open_dialog(FileAction::Open);
        }
        if save && !self.buffer.is_empty() {
            self.open_dialog(FileAction::Save);
        }
        if copy && self.hex.focused && !self.buffer.is_empty() {
            self.copy_selection(ctx);
        }
        if find && !self.buffer.is_empty() {
            self.dialogs.find = Some((String::new(), true));
        }
        if goto && !self.buffer.is_empty() {
            self.dialogs.goto = Some(String::new());
        }
        if all && self.hex.focused && !self.buffer.is_empty() {
            self.hex.anchor = Some(0);
            self.hex.cursor = self.buffer.len() - 1;
        }
    }

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let frame_count = self.frame_count;
        let Some(plan) = &mut self.screenshot else { return };
        ctx.request_repaint();
        if plan.done.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if frame_count >= plan.frames && !plan.requested {
            plan.requested = true;
            let path = plan.path.clone();
            let done = plan.done.clone();
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |img| {
                let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                let png = crate::codec::png_encode(img.resolution()[0] as u32, img.resolution()[1] as u32, &rgba);
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = std::fs::write(&path, png) {
                    eprintln!("could not save screenshot: {e}");
                }
                done.store(true, Ordering::Relaxed);
                ctx2.request_repaint();
            });
        }
    }
}

fn note_color(index: usize) -> Color32 {
    let [r, g, b] = crate::notes::COLORS[index.min(crate::notes::COLORS.len() - 1)].1;
    Color32::from_rgb(r, g, b)
}

/// Colour of bytes that differ from the compared dump, readable on either theme.
fn diff_color(dark: bool) -> Color32 {
    if dark {
        DIFF
    } else {
        Color32::from_rgb(190, 100, 0)
    }
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

pub(crate) fn load_chip_db(settings: &Settings) -> (ChipDb, String) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = &settings.chip_list {
        candidates.push(p.clone());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("chiplist.dat"));
            candidates.push(dir.join("chiplist.xml"));
        }
    }
    for p in candidates {
        if p.exists() {
            if let Ok(db) = ChipDb::load_file(&p) {
                let n = db.chips.len();
                return (db, format!("Chip list loaded from {} ({n} chips).", p.display()));
            }
        }
    }
    let db = ChipDb::builtin();
    let n = db.chips.len();
    let db_source = db.source.clone();
    (db, format!("Using the {} ({n} chips). A different chip list file can be loaded from the Chip menu.", db_source))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.apply_theme(&ctx);
        self.poll_job();
        self.poll_file_dialog();
        self.poll_serial(&ctx);
        self.probe_programmer();
        self.handle_shortcuts(&ctx);
        if self.busy() || self.pending_file.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }

        let panel_fill = ui.visuals().panel_fill;
        egui::Panel::top("menu")
            .frame(Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(8, 4)))
            .show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar")
            .frame(Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(10, 6)))
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status")
            .exact_size(28.0)
            .frame(Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("log")
            .resizable(true)
            .default_size(150.0)
            .min_size(80.0)
            .frame(Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| self.bottom_panel(ui));
        egui::Panel::left("side")
            .resizable(true)
            .default_size(270.0)
            .min_size(230.0)
            .frame(Frame::new().fill(panel_fill).inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui));
            });
        egui::CentralPanel::default_margins().show(ui, |ui| self.central(ui));

        self.dialogs(&ctx);
        self.frame_count += 1;
        self.screenshot_step(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        if self.screenshot.is_none() {
            self.settings.notebook = self.notebook.as_ref().map(|n| n.book.dir.clone());
            self.settings.save();
        }
    }
}
