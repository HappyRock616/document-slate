//! Scan Slate (the fifth app, purple): photograph documents and get a clean, searchable PDF.
//!
//! - Opens straight into the camera (Android's own camera app: no camera permission needed);
//!   "Import" takes saved pictures and PDFs (Android's file picker, several at once).
//! - Each photo, on a background thread: the sheet's edges are found, the page is straightened
//!   (perspective correction), cleaned up, its background made one solid color, its size snapped
//!   to a common one (Letter, A4, envelope, business card, receipt…). The cleaned page shows
//!   at once; then its text is recognized (OCR) and added as an invisible, searchable layer,
//!   while a red scanner beam moves down the page as the progress bar. See `slate_pdf::scan`.
//! - An imported PDF: pages that already have text are kept as they are; picture-only pages (an
//!   old scan) are cleaned up and recognized like photos (no edge finding: they are flat).
//! - The pages show as a PDF; Save writes a PDF (through Android's "save to" screen).
//! - Look, size and background are scanner defaults, remembered for the next scan; changing one
//!   re-does the pages from the original photos.
//! - A business card (the page snaps to a business card size) is saved as a contact card (.vcf)
//!   unless another format is picked: its text is sorted into name, phones, e-mail and so on
//!   (`vcard.rs`), a barcode on the card fills in the web site (or the whole contact), and the
//!   details show in a card to check before Save or "Add to Contacts".

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

use eframe::egui;
use serde::{Deserialize, Serialize};
use slate_pdf::scan::{self, ScanLook, ScanOptions, ScannedPage, SizeChoice};
use slate_pdf::scan_card;
use slate_pdf::scan_export::{export_scan, OfficeFormat};
use slate_pdf::PdfDoc;

use crate::chrome;
use crate::doc_screen::{DocScreen, ScreenCtx};
use crate::edit_bar::FileAction;
use crate::pdf_ui::PdfScreen;
use crate::theme::Tool;
use crate::vcard::{self, Contact, PhoneKind};

/// Background colors offered (name, RGB). The first is the default.
pub const BACKGROUNDS: [(&str, [u8; 3]); 5] = [
    ("White", [255, 255, 255]),
    ("Off-white", [250, 248, 242]),
    ("Light gray", [236, 238, 240]),
    ("Cream", [250, 243, 224]),
    ("Light blue", [234, 242, 250]),
];

/// What a scan can be saved as: (id, menu label, file extension, engine writer). PDF is the
/// scan itself; the contact card is written by `vcard.rs`; the others are the engine's own export
/// writers.
pub const FORMATS: [(&str, &str, &str, Option<OfficeFormat>); 8] = [
    ("pdf", "PDF, searchable", "pdf", None),
    ("docx", "Word", "docx", Some(OfficeFormat::Docx)),
    ("pptx", "PowerPoint", "pptx", Some(OfficeFormat::Pptx)),
    ("rtf", "Rich text", "rtf", Some(OfficeFormat::Rtf)),
    ("html", "Web page", "html", Some(OfficeFormat::Html)),
    ("html-plain", "Web page, plain", "html", Some(OfficeFormat::HtmlSimple)),
    ("md", "Markdown", "md", Some(OfficeFormat::Markdown)),
    ("vcf", "Contact card", "vcf", None),
];

/// The contact card format (never remembered as the default: it is chosen per scan).
const VCF: (&str, &str, &str, Option<OfficeFormat>) = FORMATS[7];

/// The card pictures in the contact card are at most this wide (pixels).
const THUMB_WIDTH: u32 = 720;

/// The scanner's remembered defaults (a small JSON file in the app's private folder).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Prefs {
    look: String,
    background: [u8; 3],
    /// "auto", "as-shot" or a size name from `scan::SIZES`.
    size: String,
    /// Recognize text after each capture.
    ocr: bool,
    /// Output format (an id from [`FORMATS`]); PDF until the user picks another, then that one.
    format: String,
    /// How fast this device recognizes text: seconds per √(square inch) of page, measured on
    /// earlier pages (0 = not measured yet). Paces the scanner beam.
    ocr_pace: f32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { look: "Color".into(), background: BACKGROUNDS[0].1, size: "auto".into(), ocr: true, format: "pdf".into(), ocr_pace: 0.0 }
    }
}

impl Prefs {
    fn file(dir: &Path) -> PathBuf {
        dir.join("scan-prefs.json")
    }
    fn load(dir: &Path) -> Prefs {
        std::fs::read(Self::file(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn save(&self, dir: &Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(Self::file(dir), b);
        }
    }
    /// The output format: (id, label, extension, writer).
    fn format(&self) -> (&'static str, &'static str, &'static str, Option<OfficeFormat>) {
        FORMATS.into_iter().find(|f| f.0 == self.format).unwrap_or(FORMATS[0])
    }
    fn options(&self) -> ScanOptions {
        let look = ScanLook::ALL.into_iter().find(|l| l.label() == self.look).unwrap_or_default();
        let size = match self.size.as_str() {
            "auto" => SizeChoice::Auto,
            "as-shot" => SizeChoice::AsShot,
            name => scan::SIZES.iter().find(|s| s.name == name).map_or(SizeChoice::Auto, |s| SizeChoice::Fixed(*s)),
        };
        ScanOptions { look, background: self.background, size, ..ScanOptions::default() }
    }
}

/// One photo or imported PDF, and what became of it.
struct Shot {
    name: String,
    /// The file as taken or picked.
    bytes: Vec<u8>,
    pdf: bool,
    /// What it became: one page for a photo, one per page for a PDF (`None`: not done yet).
    pages: Option<Vec<ScannedPage>>,
    /// Pages the user deleted (indexes into `pages`); they stay out when the pages are redone.
    dropped: Vec<usize>,
    /// Pages (indexes into `pages`) whose text is still being recognized.
    unread: Vec<usize>,
    /// The cleaned pages before their text was added (Retry OCR starts from these).
    pre_ocr: Vec<Vec<u8>>,
    /// Handed to a worker this round.
    sent: bool,
    /// Stays the same for the shot's life (results find their shot by it, even after others
    /// were deleted).
    id: u64,
}

impl Shot {
    fn new(name: &str, bytes: Vec<u8>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let pdf = bytes.starts_with(b"%PDF") || name.to_ascii_lowercase().ends_with(".pdf");
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Shot { name: name.to_owned(), bytes, pdf, pages: None, dropped: Vec::new(), unread: Vec::new(), pre_ocr: Vec::new(), sent: false, id }
    }

    /// The pages still in the scan.
    fn kept(&self) -> impl Iterator<Item = (usize, &ScannedPage)> {
        self.pages.iter().flatten().enumerate().filter(|(i, _)| !self.dropped.contains(i))
    }
}

/// What a worker thread reports. Results find their shot by its id.
enum Msg {
    /// A shot was straightened and cleaned (no text yet): show it now. `ocr` lists the pages
    /// whose text will be recognized next.
    Cleaned { shot: u64, result: Result<(Vec<ScannedPage>, Vec<usize>), String> },
    /// Recognition of one page started.
    Reading { shot: u64, page: usize },
    /// One page read: its new PDF (with the text layer) when words were found, and the words.
    Read { shot: u64, page: usize, result: Result<(Option<Vec<u8>>, usize), String> },
    /// No OCR models in this build: pages stay without text.
    NoModels,
    /// The pages read as a business card (`reading`: which reading; older ones are dropped).
    Card { reading: u64, result: Result<CardRead, String> },
}

/// A business card, read.
struct CardRead {
    contact: Contact,
    /// Each side's picture (width, height, RGBA) for the contact card.
    pictures: Vec<(u32, u32, Vec<u8>)>,
    /// Barcodes found on the card.
    barcodes: usize,
}

/// A worker's message, with the settings round it belongs to (a newer round, after a setting
/// changed, makes older results stale).
struct Done {
    round: u64,
    msg: Msg,
}

/// A page whose text is being recognized right now: the scanner beam moves over it.
struct Reading {
    shot: u64,
    page: usize,
    since: Instant,
    /// The page's √(square inches): recognition time grows about with it.
    size: f32,
}

/// The beam's pace before this device was ever timed (seconds per √(square inch): a Letter page
/// in about 10 s).
const PACE_GUESS: f32 = 1.0;

pub struct ScanScreen {
    /// The file name it will be saved as (name and extension).
    name: String,
    /// The output name without extension, as shown in the name field.
    stem: String,
    /// The user typed a name: format changes keep it.
    stem_edited: bool,
    /// The file this scan was opened from (a picture or PDF), if any.
    source: Option<String>,
    /// Save replaces the original file (only offered when it has the output's format).
    replace: bool,
    shots: Vec<Shot>,
    prefs: Prefs,
    prefs_dir: Option<PathBuf>,
    /// The pages as a PDF, shown with Page Slate's viewer.
    view: Option<PdfScreen>,
    editing: bool,
    /// Results of every worker arrive here (workers get a clone of `tx`).
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    /// The settings round; workers of an older round stop at their next step.
    round: Arc<AtomicU64>,
    /// Shots handed to a worker whose cleaned pages haven't arrived yet.
    waiting: usize,
    /// Pages being recognized now (one per worker).
    reading: Vec<Reading>,
    /// Whether the last poll found work going on (to say "done" once, when it ends).
    was_busy: bool,
    /// Asked for once, on the first frame (open the camera).
    first_action: Option<FileAction>,
    saved: bool,
    note: Option<String>,
    words: usize,
    /// Imported PDF pages kept as they were (they had text).
    kept_as_is: usize,
    ocr_missing: bool,
    /// Saved as a contact card (.vcf): chosen automatically for a business card, or picked.
    vcf: bool,
    /// The user picked a format for this scan (no automatic choice any more).
    format_picked: bool,
    /// The contact read from the card (edited in the contact card).
    contact: Option<Contact>,
    /// The card's sides, for the contact card, and their textures (made on the UI thread).
    card_pictures: Vec<(u32, u32, Vec<u8>)>,
    card_textures: Vec<egui::TextureHandle>,
    /// The pages changed since the card was read.
    card_stale: bool,
    card_reading: bool,
    /// Counts readings of the card: a result of an older one is dropped.
    card_gen: u64,
    /// What the barcode added, shown in the contact card.
    card_note: Option<String>,
    /// Put the card's picture in the contact as its photo.
    use_photo: bool,
    /// The contact card was tapped (viewer mode: show the bars).
    tapped: bool,
    /// Where to scroll the contact card on the next frame (a drag that began on a field).
    card_scroll: Option<f32>,
}

impl ScanScreen {
    /// A new scan: opens the camera on the first frame.
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut s = Self {
            name: String::new(),
            stem: String::new(),
            stem_edited: false,
            source: None,
            replace: false,
            shots: Vec::new(),
            prefs: Prefs::default(),
            prefs_dir: None,
            view: None,
            editing: true,
            tx,
            rx,
            round: Arc::new(AtomicU64::new(0)),
            waiting: 0,
            reading: Vec::new(),
            was_busy: false,
            first_action: Some(FileAction::TakePhoto),
            saved: false,
            note: None,
            words: 0,
            kept_as_is: 0,
            ocr_missing: false,
            vcf: false,
            format_picked: false,
            contact: None,
            card_pictures: Vec::new(),
            card_textures: Vec::new(),
            card_stale: false,
            card_reading: false,
            card_gen: 0,
            card_note: None,
            use_photo: true,
            tapped: false,
            card_scroll: None,
        };
        s.refresh_name();
        s
    }

    /// The output format: (id, label, extension, writer).
    fn format(&self) -> (&'static str, &'static str, &'static str, Option<OfficeFormat>) {
        if self.vcf { VCF } else { self.prefs.format() }
    }

    /// A business card is saved as a contact card, unless the user picked a format.
    fn auto_format(&mut self) {
        if self.format_picked {
            return;
        }
        let card = self.shots.iter().flat_map(|s| s.kept()).next().is_some_and(|(_, p)| p.size_name.starts_with("Business card"));
        if card != self.vcf {
            self.vcf = card;
            self.card_stale = true;
            self.refresh_name();
            if card {
                self.note = Some("Business card: it will be saved as a contact card (.vcf)".into());
            }
        }
    }

    /// Whether the contact card shows instead of the pages.
    fn card_showing(&self) -> bool {
        self.vcf && self.view.is_some() && !self.working()
    }

    /// Read the pages as a business card, on a worker thread.
    fn read_card(&mut self) {
        self.card_stale = false;
        self.card_gen += 1;
        let pages: Vec<(ScannedPage, Option<Vec<u8>>)> =
            self.shots.iter().flat_map(|s| s.kept().map(move |(_, p)| (p.clone(), (!s.pdf).then(|| s.bytes.clone())))).collect();
        if pages.is_empty() {
            self.contact = None;
            self.card_pictures.clear();
            self.card_textures.clear();
            return;
        }
        let (reading, round, tx) = (self.card_gen, self.round.load(Ordering::SeqCst), self.tx.clone());
        self.card_reading = true;
        let started = std::thread::Builder::new().name("scan-card".into()).spawn(move || {
            let _ = tx.send(Done { round, msg: Msg::Card { reading, result: read_contact(pages) } });
        });
        if let Err(e) = started {
            self.card_reading = false;
            self.note = Some(format!("Couldn't start reading the card: {e}"));
        }
    }

    /// The contact as it will be saved: empty rows left out, the photo only when wanted.
    fn contact_to_save(&self) -> Option<Contact> {
        let mut c = self.contact.clone()?;
        c.phones.retain(|p| !p.number.trim().is_empty());
        c.emails.retain(|e| !e.trim().is_empty());
        c.urls.retain(|u| !u.trim().is_empty());
        if !self.use_photo {
            c.photo = None;
        }
        Some(c)
    }

    /// Hand the contact to the phone's contacts app (it asks where to add it).
    fn add_to_contacts(&mut self) {
        let Some(c) = self.contact_to_save() else {
            self.note = Some("The card hasn't been read yet".into());
            return;
        };
        let Some(dir) = self.prefs_dir.clone() else { return };
        let dir = dir.join("share");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(crate::word_viewer::safe_file_name(&format!("{}.vcf", c.display_name())));
        if let Err(e) = std::fs::write(&path, c.to_vcard()) {
            self.note = Some(format!("Couldn't write the contact: {e}"));
            return;
        }
        #[cfg(target_os = "android")]
        if let Some(app) = crate::android_bridge::app() {
            match crate::android_bridge::view_file(app, &path, "text/x-vcard") {
                Ok(true) => {}
                Ok(false) => self.note = Some("No contacts app here can add it: Save the .vcf file instead".into()),
                Err(e) => self.note = Some(format!("Couldn't open the contacts app: {e}")),
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            self.note = Some(format!("Desktop: wrote {}", path.display()));
        }
    }

    /// The contact card: the card's sides and its details, to check and correct before saving.
    fn contact_card(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) {
        let ctx = ui.ctx().clone();
        if self.card_textures.len() != self.card_pictures.len() {
            self.card_textures = self
                .card_pictures
                .iter()
                .enumerate()
                .map(|(i, (w, h, rgba))| {
                    let img = egui::ColorImage::from_rgba_premultiplied([*w as usize, *h as usize], rgba);
                    ctx.load_texture(format!("scan-card-{i}"), img, egui::TextureOptions::LINEAR)
                })
                .collect();
        }
        let editing = self.editing;
        let accent = cx.accent;
        let mut changed = false;
        let mut add = false;
        let mut area = egui::ScrollArea::vertical().id_salt("scan-contact").auto_shrink([false, false]);
        if let Some(y) = self.card_scroll.take() {
            area = area.vertical_scroll_offset(y);
        }
        let out = area.show(ui, |ui| {
            let width = (ui.available_width() - 32.0).min(560.0);
            let side = ((ui.available_width() - width) / 2.0).max(16.0);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.label(egui::RichText::new("Contact card").font(crate::theme::brand_font(20.0)).color(accent));
                    for t in &self.card_textures {
                        let size = t.size_vec2();
                        let w = width.min(size.x);
                        let r = ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(w, w * size.y / size.x.max(1.0))).corner_radius(8).sense(egui::Sense::click()));
                        if r.clicked() {
                            self.tapped = true;
                        }
                        ui.add_space(6.0);
                    }
                    if self.card_reading || self.card_stale {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new());
                            ui.label("Reading the card…");
                        });
                        ctx.request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    if let Some(n) = &self.card_note {
                        ui.label(egui::RichText::new(n).weak());
                    }
                    let Some(c) = self.contact.as_mut() else { return };
                    let field = |ui: &mut egui::Ui, label: &str, v: &mut String, rows: usize| -> bool {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(label).weak());
                        let edit = if rows > 1 { egui::TextEdit::multiline(v).desired_rows(rows) } else { egui::TextEdit::singleline(v) };
                        ui.add_sized([width, if rows > 1 { 22.0 * rows as f32 } else { 34.0 }], edit.interactive(editing).font(egui::FontId::proportional(16.0))).changed()
                    };
                    changed |= field(ui, "Name", &mut c.name, 1);
                    changed |= field(ui, "Job title", &mut c.title, 1);
                    changed |= field(ui, "Company", &mut c.org, 1);
                    // Phone numbers: each with its kind, removable; more can be added.
                    let mut drop = None;
                    for (i, p) in c.phones.iter_mut().enumerate() {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt(("scan-phone-kind", i)).selected_text(p.kind.label()).width(120.0).show_ui(ui, |ui| {
                                for k in PhoneKind::ALL {
                                    if ui.selectable_label(p.kind == k, k.label()).clicked() && editing {
                                        p.kind = k;
                                        changed = true;
                                    }
                                }
                            });
                            let w = (width - 120.0 - 56.0).max(80.0);
                            changed |= ui.add_sized([w, 34.0], egui::TextEdit::singleline(&mut p.number).interactive(editing).font(egui::FontId::proportional(16.0))).changed();
                            if editing && ui.add(egui::Button::new("\u{00d7}").min_size(egui::vec2(36.0, 34.0))).on_hover_text("Remove").clicked() {
                                drop = Some(i);
                            }
                        });
                    }
                    if let Some(i) = drop {
                        c.phones.remove(i);
                        changed = true;
                    }
                    let list = |ui: &mut egui::Ui, label: &str, items: &mut Vec<String>, changed: &mut bool| {
                        let mut drop = None;
                        for (i, v) in items.iter_mut().enumerate() {
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new(label).weak());
                            ui.horizontal(|ui| {
                                *changed |= ui.add_sized([(width - 44.0).max(80.0), 34.0], egui::TextEdit::singleline(v).interactive(editing).font(egui::FontId::proportional(16.0))).changed();
                                if editing && ui.add(egui::Button::new("\u{00d7}").min_size(egui::vec2(36.0, 34.0))).on_hover_text("Remove").clicked() {
                                    drop = Some(i);
                                }
                            });
                        }
                        if let Some(i) = drop {
                            items.remove(i);
                            *changed = true;
                        }
                    };
                    list(ui, "E-mail", &mut c.emails, &mut changed);
                    list(ui, "Website", &mut c.urls, &mut changed);
                    if editing {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("+ Phone").clicked() {
                                c.phones.push(vcard::Phone { kind: PhoneKind::Work, number: String::new() });
                            }
                            if ui.button("+ E-mail").clicked() {
                                c.emails.push(String::new());
                            }
                            if ui.button("+ Website").clicked() {
                                c.urls.push(String::new());
                            }
                        });
                    }
                    changed |= field(ui, "Address", &mut c.address, 3);
                    changed |= field(ui, "Note", &mut c.note, 2);
                    ui.add_space(6.0);
                    if c.photo.is_some() && ui.add_enabled(editing, egui::Checkbox::new(&mut self.use_photo, "Use the card's picture as the contact photo")).changed() {
                        changed = true;
                    }
                    ui.add_space(10.0);
                    let button = egui::Button::new(egui::RichText::new("Add to Contacts").size(17.0).color(crate::theme::ON_ACCENT)).fill(accent).min_size(egui::vec2(width, 46.0)).corner_radius(23);
                    if ui.add(button).on_hover_text("Opens the contacts app with this card").clicked() {
                        add = true;
                    }
                    ui.label(egui::RichText::new("Save keeps the card as a .vcf file.").weak());
                    ui.add_space(cx.bottom_inset + 24.0);
                });
            });
        });
        // On the phone a swipe that starts on a field doesn't reach the scroll area: scroll by the
        // finger's movement here (unless the swipe is selecting text in the field being typed in).
        let (dragging, origin, dy) = ctx.input(|i| (i.pointer.is_decidedly_dragging(), i.pointer.press_origin(), i.pointer.delta().y));
        let area_drag = ctx.dragged_id() == Some(out.id.with("area"));
        let typing_drag = ctx.memory(|m| m.focused()).zip(origin).is_some_and(|(f, o)| ctx.read_response(f).is_some_and(|r| r.rect.contains(o)));
        if dragging && dy != 0.0 && !area_drag && !typing_drag && origin.is_some_and(|o| out.inner_rect.contains(o)) {
            let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
            self.card_scroll = Some((out.state.clamped_offset().y - dy).clamp(0.0, max));
            ctx.request_repaint();
        }
        if changed {
            self.saved = false;
        }
        if add {
            self.add_to_contacts();
        }
    }

    /// A scan of a picture or PDF opened from the file list or another app.
    pub fn from_photo(name: &str, bytes: &[u8]) -> Self {
        let mut s = Self::new();
        s.first_action = None;
        s.source = Some(name.to_owned());
        s.shots.push(Shot::new(name, bytes.to_vec()));
        s.refresh_name();
        s
    }

    /// Whether Save may replace the original: it has the output's format.
    fn can_replace(&self) -> bool {
        self.source.as_deref().is_some_and(|src| ext_of(src).eq_ignore_ascii_case(self.format().2))
    }

    /// The name a scan gets until the user types one: the original's name with "_OCR" (or the
    /// original's own name when replacing it), or "Scan_" and today's date for a camera scan.
    fn default_stem(&self) -> String {
        match &self.source {
            Some(src) if self.replace && self.can_replace() => stem_of(src).to_owned(),
            Some(src) => format!("{}_OCR", stem_of(src)),
            None => scan_name(),
        }
    }

    /// Recompute the file name after the name, the format or Replace changed.
    fn refresh_name(&mut self) {
        if !self.can_replace() {
            self.replace = false;
        }
        if !self.stem_edited || self.replace {
            self.stem = self.default_stem();
        }
        self.name = match (&self.source, self.replace) {
            (Some(src), true) => src.clone(),
            _ => format!("{}.{}", self.stem.trim(), self.format().2),
        };
    }

    /// The name field, the format menu and (for a file of the same format) Replace the original.
    fn output_row(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) {
        let accent = cx.accent;
        let (_, label, ext, _) = self.format();
        let mut changed = false;
        let row = egui::vec2(ui.available_width(), 38.0);
        ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // The format menu on the right, the name field filling the rest.
            // Room on the right for the down-arrow, painted (the UI font has no arrow glyph).
            let button = egui::Button::new(egui::RichText::new(format!("{}      ", short_label(self.format().0))).size(15.0).color(crate::theme::ON_ACCENT))
                .fill(accent)
                .min_size(egui::vec2(72.0, 36.0))
                .corner_radius(8);
            let r = ui.add(button).on_hover_text(format!("Output format: {label} (.{ext})"));
            let c = egui::pos2(r.rect.right() - 16.0, r.rect.center().y);
            ui.painter().add(egui::Shape::convex_polygon(
                vec![c + egui::vec2(-5.0, -3.0), c + egui::vec2(5.0, -3.0), c + egui::vec2(0.0, 3.0)],
                crate::theme::ON_ACCENT,
                egui::Stroke::NONE,
            ));
            let current = self.format().0;
            let mut pick = None;
            egui::Popup::menu(&r).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                ui.set_min_width(230.0);
                ui.style_mut().spacing.button_padding = egui::vec2(12.0, 10.0);
                ui.label(egui::RichText::new("Save the scan as").weak());
                for (id, label, ext, _) in FORMATS {
                    let text = format!("{}{label}  (.{ext})", if current == id { "\u{2022} " } else { "" });
                    if chrome::menu_item(ui, &text) {
                        pick = Some(id);
                        ui.close();
                    }
                }
            });
            if let Some(id) = pick {
                self.format_picked = true;
                // The contact card is for this scan only; other formats become the default.
                self.vcf = id == VCF.0;
                if self.vcf {
                    self.card_stale = true;
                } else {
                    self.set_prefs(|p| p.format = id.to_owned());
                }
                changed = true;
            }
            let edit = egui::TextEdit::singleline(&mut self.stem).hint_text("File name").interactive(!self.replace).font(egui::FontId::proportional(16.0)).vertical_align(egui::Align::Center);
            let resp = ui.add_sized([ui.available_width(), 36.0], edit);
            if resp.changed() {
                self.stem_edited = !self.stem.trim().is_empty();
                changed = true;
            }
        });
        if self.can_replace() {
            let src = self.source.clone().unwrap_or_default();
            if ui.checkbox(&mut self.replace, format!("Replace the original ({src})")).changed() {
                changed = true;
            }
        }
        if changed {
            self.saved = false;
            self.refresh_name();
        }
    }

    /// Clean and read every page again from the original photos and files.
    fn retry_scan(&mut self) {
        self.words = 0;
        self.kept_as_is = 0;
        self.ocr_missing = false;
        self.note = None;
        self.process(true);
    }

    /// Read the text of the cleaned pages again (the cleaning is kept).
    fn retry_ocr(&mut self) {
        if self.waiting > 0 {
            self.note = Some("Wait for the pages to be cleaned first".into());
            return;
        }
        self.round.fetch_add(1, Ordering::SeqCst);
        self.reading.clear();
        self.words = 0;
        self.ocr_missing = false;
        self.note = None;
        let mut todo: Vec<(u64, Vec<(usize, Vec<u8>)>)> = Vec::new();
        for s in &mut self.shots {
            let Some(pages) = s.pages.as_mut() else { continue };
            let mut mine = Vec::new();
            for (i, p) in pages.iter_mut().enumerate() {
                if p.size_name == scan::ORIGINAL {
                    continue;
                }
                if let Some(clean) = s.pre_ocr.get(i) {
                    p.pdf = clean.clone();
                }
                mine.push((i, p.pdf.clone()));
            }
            s.unread = mine.iter().map(|(i, _)| *i).collect();
            todo.push((s.id, mine));
        }
        self.rebuild_view();
        if todo.iter().all(|(_, p)| p.is_empty()) {
            self.note = Some("These pages already have their own text: nothing to read".into());
            return;
        }
        let round = self.round.load(Ordering::SeqCst);
        let live = self.round.clone();
        let tx = self.tx.clone();
        if let Err(e) = std::thread::Builder::new().name("scan-ocr".into()).spawn(move || read_pages(&tx, round, &live, todo)) {
            self.shots.iter_mut().for_each(|s| s.unread.clear());
            self.note = Some(format!("Couldn't start reading: {e}"));
        }
    }

    fn opts(&self) -> ScanOptions {
        self.prefs.options()
    }

    /// Process every shot that has no page yet (or all of them, after a setting changed).
    ///
    /// The worker first cleans every shot of the round and sends each one as soon as it is ready
    /// (the user sees the cleaned pages right away), then recognizes their text page by page.
    fn process(&mut self, all: bool) {
        if all {
            // A new settings round: older workers stop, their results are dropped.
            self.round.fetch_add(1, Ordering::SeqCst);
            self.reading.clear();
            self.waiting = 0;
            self.shots.iter_mut().for_each(|s| {
                s.pages = None;
                s.unread.clear();
                s.sent = false;
            });
        }
        let todo: Vec<(u64, String, Vec<u8>, bool)> = self
            .shots
            .iter_mut()
            .filter(|s| s.pages.is_none() && !s.sent)
            .map(|s| {
                s.sent = true;
                (s.id, s.name.clone(), s.bytes.clone(), s.pdf)
            })
            .collect();
        if todo.is_empty() {
            return;
        }
        let round = self.round.load(Ordering::SeqCst);
        let live = self.round.clone();
        let opts = self.opts();
        let ocr = self.prefs.ocr;
        let tx = self.tx.clone();
        let count = todo.len();
        self.waiting += count;
        let started = std::thread::Builder::new().name("scan".into()).spawn(move || {
            let stale = || live.load(Ordering::SeqCst) != round;
            let send = |msg| tx.send(Done { round, msg }).is_ok();
            // 1. Clean every shot; each shows as soon as it's done.
            let mut cleaned: Vec<(u64, Vec<(usize, Vec<u8>)>)> = Vec::new();
            for (shot, name, bytes, pdf) in todo {
                if stale() {
                    return;
                }
                let result = clean_one(&name, &bytes, pdf, &opts, ocr);
                if let Ok((pages, read)) = &result {
                    cleaned.push((shot, read.iter().map(|&i| (i, pages[i].pdf.clone())).collect()));
                }
                if !send(Msg::Cleaned { shot, result }) {
                    return;
                }
            }
            // 2. Recognize the text, page by page.
            read_pages(&tx, round, &live, cleaned);
        });
        if let Err(e) = started {
            self.waiting -= count;
            self.note = Some(format!("Couldn't start scanning: {e}"));
        }
    }

    /// Whether pages are still being cleaned or read.
    fn working(&self) -> bool {
        self.waiting > 0 || self.shots.iter().any(|s| !s.unread.is_empty())
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let round = self.round.load(Ordering::SeqCst);
        let mut changed = false;
        while let Ok(d) = self.rx.try_recv() {
            // A card reading is matched by its own count (it doesn't stop with a round).
            if d.round != round && !matches!(d.msg, Msg::Card { .. }) {
                continue;
            }
            match d.msg {
                Msg::Card { reading, result } => {
                    if reading != self.card_gen {
                        continue;
                    }
                    self.card_reading = false;
                    match result {
                        Ok(r) => {
                            self.card_note = match (r.barcodes, self.prefs.ocr && !self.ocr_missing) {
                                (0, true) => None,
                                (0, false) => Some("Text recognition is off: turn OCR on to read the card".into()),
                                (1, _) => Some("The barcode on the card filled in what it carries".into()),
                                (n, _) => Some(format!("{n} barcodes on the card filled in what they carry")),
                            };
                            if r.contact.is_empty() && self.card_note.is_none() {
                                self.card_note = Some("No contact details could be read off the card: type them in".into());
                            }
                            self.contact = Some(r.contact);
                            self.card_pictures = r.pictures;
                            self.card_textures.clear();
                            self.saved = false;
                        }
                        Err(e) => self.note = Some(format!("The card couldn't be read: {e}")),
                    }
                }
                Msg::Cleaned { shot, result } => {
                    self.waiting = self.waiting.saturating_sub(1);
                    let Some(si) = self.shots.iter().position(|s| s.id == shot) else { continue };
                    match result {
                        Ok((pages, read)) => {
                            let s = &mut self.shots[si];
                            if !s.pdf && pages.first().is_some_and(|p| !p.edges_found) {
                                self.note = Some("Couldn't find the page's edges in one photo: kept the whole photo".into());
                            }
                            self.kept_as_is += pages.iter().filter(|p| p.size_name == scan::ORIGINAL).count();
                            s.pre_ocr = pages.iter().map(|p| p.pdf.clone()).collect();
                            s.pages = Some(pages);
                            s.unread = read;
                        }
                        Err(e) => {
                            let what = if self.shots[si].pdf { "A PDF" } else { "A photo" };
                            self.note = Some(format!("{what} couldn't be scanned: {e}"));
                            self.shots.remove(si);
                        }
                    }
                    changed = true;
                }
                Msg::Reading { shot, page } => {
                    self.reading.retain(|r| r.shot != shot);
                    let pages = self.shots.iter().find(|s| s.id == shot).and_then(|s| s.pages.as_ref());
                    let size = pages.and_then(|p| p.get(page)).map_or(9.7, |p| ((p.width_pt * p.height_pt) as f32 / 5184.0).sqrt().max(1.0));
                    self.reading.push(Reading { shot, page, since: Instant::now(), size });
                }
                Msg::Read { shot, page, result } => {
                    if let Some(r) = self.reading.iter().position(|r| r.shot == shot && r.page == page) {
                        let r = self.reading.remove(r);
                        let rate = r.since.elapsed().as_secs_f32() / r.size;
                        let old = self.prefs.ocr_pace;
                        // Remembered for next time; recent pages count most.
                        self.set_prefs(|p| p.ocr_pace = if old > 0.0 { old * 0.6 + rate * 0.4 } else { rate });
                    }
                    let Some(s) = self.shots.iter_mut().find(|s| s.id == shot) else { continue };
                    s.unread.retain(|&p| p != page);
                    match result {
                        Ok((pdf, words)) => {
                            self.words += words;
                            if let (Some(pdf), Some(p)) = (pdf, s.pages.as_mut().and_then(|p| p.get_mut(page))) {
                                p.pdf = pdf;
                                changed = true;
                            }
                        }
                        Err(e) => self.note = Some(format!("The text of one page couldn't be read: {e}")),
                    }
                }
                Msg::NoModels => {
                    self.ocr_missing = true;
                    self.reading.clear();
                    self.shots.iter_mut().for_each(|s| s.unread.clear());
                }
            }
        }
        let working = self.working();
        if working {
            // The beam moves smoothly; results are picked up as they come.
            ctx.request_repaint_after(std::time::Duration::from_millis(if self.reading.is_empty() { 200 } else { 33 }));
        }
        if changed {
            self.saved = false;
            self.card_stale = true;
            self.rebuild_view();
            self.auto_format();
        }
        if self.vcf && self.card_stale && !self.working() && !self.card_reading {
            self.read_card();
        }
        if self.was_busy && !working {
            let n = self.pages().len();
            let pages = if n == 1 { "1 page".to_owned() } else { format!("{n} pages") };
            let mut text = if self.ocr_missing {
                format!("{pages} scanned. {}", crate::ocr_models::MISSING)
            } else if self.prefs.ocr {
                format!("{pages} scanned, {} words recognized", self.words)
            } else {
                format!("{pages} scanned")
            };
            if self.kept_as_is > 0 {
                let k = self.kept_as_is;
                text += &format!(" ({k} PDF page{} already had text and {} kept as {})", if k == 1 { "" } else { "s" }, if k == 1 { "was" } else { "were" }, if k == 1 { "it was" } else { "they were" });
            }
            self.note.get_or_insert(text);
        }
        self.was_busy = working;
        self.update_beams();
    }

    /// Tell the viewer where the scanner beam is on each page being read. The beam reaches the
    /// bottom only when the page's text really is in: it moves at the pace earlier pages took,
    /// slows near the end if this page takes longer, and the page is redrawn with its text the
    /// moment recognition finishes.
    fn update_beams(&mut self) {
        let Some(v) = self.view.as_mut() else { return };
        let pace = if self.prefs.ocr_pace > 0.0 { self.prefs.ocr_pace } else { PACE_GUESS };
        let mut beams = Vec::new();
        for r in &self.reading {
            let mut at = 0;
            for s in &self.shots {
                for (pi, _) in s.kept() {
                    if s.id == r.shot && pi == r.page {
                        beams.push((at, beam_fraction(r.since.elapsed().as_secs_f32(), (pace * r.size).max(0.5))));
                    }
                    at += 1;
                }
            }
        }
        v.set_beams(beams);
    }

    fn pages(&self) -> Vec<ScannedPage> {
        self.shots.iter().flat_map(|s| s.kept().map(|(_, p)| p.clone())).collect()
    }

    /// Which shot and which of its pages the visible page `at` is.
    fn locate(&self, mut at: usize) -> Option<(usize, usize)> {
        for (si, s) in self.shots.iter().enumerate() {
            for (pi, _) in s.kept() {
                if at == 0 {
                    return Some((si, pi));
                }
                at -= 1;
            }
        }
        None
    }

    /// Delete the visible page `at` (a photo, or one page of an imported PDF).
    fn delete_page(&mut self, at: usize) -> bool {
        let Some((si, pi)) = self.locate(at) else { return false };
        let shot = &mut self.shots[si];
        shot.dropped.push(pi);
        if shot.kept().next().is_none() {
            self.shots.remove(si);
        }
        true
    }

    fn pdf_bytes(&self) -> Result<Vec<u8>, String> {
        scan::pages_to_pdf(&self.pages()).map_err(|e| e.to_string())
    }

    fn rebuild_view(&mut self) {
        let keep = self.view.as_ref().map(|v| v.scroll_offset());
        self.view = match self.pdf_bytes() {
            Ok(bytes) => PdfScreen::open(&self.name, &bytes).ok(),
            Err(_) => None,
        };
        if let (Some(v), Some(off)) = (self.view.as_mut(), keep) {
            v.set_scroll_offset(off);
        }
    }

    fn set_prefs(&mut self, f: impl FnOnce(&mut Prefs)) {
        let before = self.prefs.clone();
        f(&mut self.prefs);
        if self.prefs != before {
            if let Some(d) = &self.prefs_dir {
                self.prefs.save(d);
            }
            let redo = self.prefs.look != before.look || self.prefs.background != before.background || self.prefs.size != before.size;
            if redo && !self.shots.is_empty() {
                self.words = 0;
                self.kept_as_is = 0;
                self.ocr_missing = false;
                self.note = None;
                self.process(true);
            }
        }
    }

    /// The empty screen: what to do first.
    fn empty_card(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) -> Option<FileAction> {
        let mut act = None;
        let area = ui.max_rect();
        let width = (area.width() - 48.0).min(380.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(egui::Rect::from_center_size(area.center(), egui::vec2(width, 300.0))), |ui| {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("Scan a document").font(crate::theme::brand_font(22.0)).color(cx.accent));
                ui.add_space(8.0);
                ui.label("Photograph a page, a receipt, an envelope or a business card, or bring in saved pictures and PDFs. Pages are straightened and cleaned up, and their text is recognized.");
                ui.add_space(16.0);
                let big = |t: &str| egui::Button::new(egui::RichText::new(t).size(17.0).color(crate::theme::ON_ACCENT)).fill(cx.accent).min_size(egui::vec2(width * 0.8, 48.0)).corner_radius(24);
                if ui.add(big("Take a photo")).clicked() {
                    act = Some(FileAction::TakePhoto);
                }
                ui.add_space(8.0);
                if ui.add(egui::Button::new(egui::RichText::new("Import pictures or PDFs").size(16.0)).min_size(egui::vec2(width * 0.8, 44.0)).corner_radius(22)).clicked() {
                    act = Some(FileAction::PickScanFiles);
                }
            });
        });
        act
    }

    fn progress_card(&self, ctx: &egui::Context, bottom: f32) {
        if self.waiting == 0 {
            return;
        }
        let screen = ctx.content_rect();
        let width = (screen.width() - 32.0).min(420.0);
        let pos = egui::pos2(screen.center().x - width / 2.0, screen.bottom() - bottom - 70.0);
        let done = self.shots.iter().filter(|s| s.pages.is_some()).count();
        let total = self.shots.len().max(1);
        let item = if self.shots.iter().any(|s| s.pdf) { "file" } else { "page" };
        egui::Area::new(egui::Id::unique("scan-progress")).order(egui::Order::Foreground).fixed_pos(pos).interactable(false).show(ctx, |ui| {
            egui::Frame::new().fill(egui::Color32::from_rgba_unmultiplied(30, 33, 36, 240)).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(width - 28.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(egui::Color32::WHITE));
                    // Only the cleaning shows here; reading the text is the beam over the page.
                    ui.label(egui::RichText::new(format!("Cleaning {item} {} of {total}…", (done + 1).min(total))).color(egui::Color32::WHITE));
                });
            });
        });
    }
}

/// Clean one photo or imported PDF (straighten, clean, solid background). Returns the pages and,
/// when `ocr` is on, which of them should then have their text recognized (pages kept as they
/// were already have text).
fn clean_one(name: &str, bytes: &[u8], pdf: bool, opts: &ScanOptions, ocr: bool) -> Result<(Vec<ScannedPage>, Vec<usize>), String> {
    let pages = if pdf {
        scan::scan_pdf(name, bytes, opts, |_, _| {})
    } else {
        scan::scan_photo(name, bytes, opts).map(|p| vec![p])
    }
    .map_err(|e| e.to_string())?;
    let read = if ocr { pages.iter().enumerate().filter(|(_, p)| p.size_name != scan::ORIGINAL).map(|(i, _)| i).collect() } else { Vec::new() };
    Ok((pages, read))
}

/// Recognize the text of `pages` (per shot: page index and its PDF), one page at a time,
/// reporting to the screen. Stops when the settings round moved on.
fn read_pages(tx: &mpsc::Sender<Done>, round: u64, live: &AtomicU64, pages: Vec<(u64, Vec<(usize, Vec<u8>)>)>) {
    let send = |msg| tx.send(Done { round, msg }).is_ok();
    if !pages.iter().any(|(_, p)| !p.is_empty()) {
        return;
    }
    if crate::ocr_models::ensure().is_err() {
        send(Msg::NoModels);
        return;
    }
    for (shot, pages) in pages {
        for (page, pdf) in pages {
            if live.load(Ordering::SeqCst) != round || !send(Msg::Reading { shot, page }) {
                return;
            }
            let result = recognize(pdf);
            if !send(Msg::Read { shot, page, result }) {
                return;
            }
        }
    }
}

/// Read every page as one business card (a two-sided card is one contact): the text sorted
/// into fields, barcodes on the card (looked for on the cleaned page, then on the original photo)
/// filling in what they carry, the front's picture as the photo.
/// Whether a code found on a business card is one: a 2-D code, or one that carries contact
/// details. Printed stripes and lines can pass for a 1-D barcode with a few digits in it; such a
/// "code" would also hide the text under it.
fn card_code(f: &slate_barcode::Found) -> bool {
    const TWO_D: [&str; 7] = ["QR code", "Micro QR code", "rMQR code", "Data Matrix", "Aztec", "PDF417", "MaxiCode"];
    TWO_D.contains(&f.symbology.as_str())
        || matches!(
            slate_barcode::classify(&f.text),
            slate_barcode::Payload::Url(_) | slate_barcode::Payload::Email { .. } | slate_barcode::Payload::Phone(_) | slate_barcode::Payload::Contact { .. }
        )
}

fn read_contact(pages: Vec<(ScannedPage, Option<Vec<u8>>)>) -> Result<CardRead, String> {
    let mut all: Option<Contact> = None;
    let mut pictures = Vec::new();
    let mut barcodes = 0;
    for (page, photo) in pages {
        let card = scan_card::read_card(&page).map_err(|e| e.to_string())?;
        let (w, h, rgba) = card.picture;
        let on_page: Vec<_> = slate_barcode::decode_rgba(w, h, &rgba).into_iter().filter(card_code).collect();
        // Text "read" off a barcode on the page is noise (codes found only on the original
        // photo can't be placed on the page).
        let pt = 72.0 / f64::from(scan_card::BARCODE_DPI);
        let codes: Vec<[f64; 4]> = on_page.iter().map(|f| f.bounds.map(|v| f64::from(v) * pt)).collect();
        let off_code = |r: &[f64; 4]| {
            let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
            !codes.iter().any(|b| cx >= b[0] && cx <= b[2] && cy >= b[1] && cy <= b[3])
        };
        let lines: Vec<(String, f64)> = card.lines.iter().filter(|l| off_code(&l.rect)).map(|l| (l.text.clone(), l.size)).collect();
        let mut c = vcard::parse(&lines);
        let mut found = on_page;
        if found.is_empty() {
            if let Some(b) = &photo {
                found = slate_barcode::decode_image_bytes(b).into_iter().filter(card_code).collect();
            }
        }
        for f in &found {
            c.apply_barcode(&slate_barcode::classify(&f.text));
        }
        barcodes += found.len();
        c.photo = Some(card.photo_jpeg);
        pictures.push(shrink(w, h, &rgba, THUMB_WIDTH));
        match all.as_mut() {
            Some(a) => a.merge(c),
            None => all = Some(c),
        }
    }
    let contact = all.ok_or("nothing scanned yet")?;
    Ok(CardRead { contact, pictures, barcodes })
}

/// A picture made at most `max_w` pixels wide (every n-th pixel: it is only shown small).
fn shrink(w: u32, h: u32, rgba: &[u8], max_w: u32) -> (u32, u32, Vec<u8>) {
    let step = w.div_ceil(max_w.max(1)).max(1);
    if step == 1 {
        return (w, h, rgba.to_vec());
    }
    let (nw, nh) = (w / step, h / step);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        for x in 0..nw {
            let i = (((y * step) * w + x * step) * 4) as usize;
            out.extend_from_slice(&rgba[i..i + 4]);
        }
    }
    (nw, nh, out)
}

/// The format menu button's text.
fn short_label(id: &str) -> &'static str {
    match id {
        "docx" => "Word",
        "pptx" => "PowerPoint",
        "rtf" => "RTF",
        "html" => "Web",
        "html-plain" => "Web, plain",
        "md" => "Markdown",
        "vcf" => "Contact",
        _ => "PDF",
    }
}

/// "letter" for "letter.pdf".
fn stem_of(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// "pdf" for "letter.pdf" ("" without one).
fn ext_of(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, e)| e)
}

/// Add an invisible, searchable text layer to one scanned page (a one-page PDF). Returns the
/// page's new PDF (`None` when no words were found: it stays as it was) and the words found.
fn recognize(pdf: Vec<u8>) -> Result<(Option<Vec<u8>>, usize), String> {
    let mut doc = PdfDoc::open_bytes(pdf, None).map_err(|e| e.to_string())?;
    let task = doc.ocr_task().ok_or("the page couldn't be read")?;
    let result = task.run(|_, _| true).map_err(|e| e.to_string())?;
    let summary = doc.apply_ocr(&result).map_err(|e| e.to_string())?;
    let bytes = if summary.words > 0 { Some(doc.save_bytes().map_err(|e| e.to_string())?.bytes) } else { None };
    Ok((bytes, summary.words))
}

/// How far down the page the beam is (0 top, 1 bottom) after `secs` of a page expected to take
/// `expect` seconds. Steady to 90 % at the expected time, then slower and slower: it never
/// reaches the bottom on its own (the page's real end does that).
fn beam_fraction(secs: f32, expect: f32) -> f32 {
    let t = (secs / expect).max(0.0);
    if t <= 1.0 {
        0.9 * t
    } else {
        0.9 + 0.08 * (1.0 - (-(t - 1.0)).exp())
    }
}

/// "Scan_2026-12-19" (local date not known without a time zone library: UTC; the name field and
/// the save screen let the user change it). A file of that name already in the folder gets a
/// number from Android's save screen, never overwritten.
fn scan_name() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    format!("Scan_{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a (year, month, day) date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl DocScreen for ScanScreen {
    fn name(&self) -> &str {
        &self.name
    }
    fn tool(&self) -> Tool {
        Tool::Scan
    }
    fn dirty(&self) -> bool {
        !self.saved && self.shots.iter().any(|s| s.kept().next().is_some())
    }
    fn editing(&self) -> bool {
        self.editing
    }
    fn set_editing(&mut self, on: bool) {
        self.editing = on;
    }
    fn show(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) {
        if self.prefs_dir.is_none() {
            self.prefs = Prefs::load(&cx.scratch);
            self.prefs_dir = Some(cx.scratch.clone());
            self.refresh_name(); // the remembered output format
        }
        if self.shots.iter().any(|s| s.pages.is_none() && !s.sent) {
            self.process(false);
        }
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if self.editing {
            let p = if cx.dark { crate::theme::Mode::Dark } else { crate::theme::Mode::Light }.palette();
            egui::Panel::top("scan_output").frame(egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(10, 8))).show(ui, |ui| self.output_row(ui, cx));
        }
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
            if self.card_showing() {
                self.contact_card(ui, cx);
            } else if let Some(v) = self.view.as_mut() {
                v.show(ui, cx);
            } else if self.waiting == 0 {
                if let Some(a) = self.empty_card(ui, cx) {
                    self.first_action = Some(a);
                }
            }
        });
        self.progress_card(&ctx, cx.bottom_inset + if self.editing { 130.0 } else { 20.0 });
        if let Some(n) = self.note.take() {
            if let Some(v) = self.view.as_mut() {
                v.show_message(n);
            } else {
                chrome::toast(&ctx, &n, cx.bottom_inset);
            }
        }
    }
    fn take_tapped(&mut self) -> bool {
        if self.card_showing() {
            return std::mem::take(&mut self.tapped);
        }
        self.view.as_mut().is_some_and(|v| v.take_tapped())
    }
    fn scrolled(&self) -> bool {
        !self.card_showing() && self.view.as_ref().is_some_and(|v| v.scrolled())
    }
    fn position(&self) -> (usize, usize) {
        self.view.as_ref().map_or((0, 1), |v| v.position())
    }
    fn search_open(&self) -> bool {
        self.view.as_ref().is_some_and(|v| v.search_open())
    }
    fn toggle_search(&mut self) {
        if let Some(v) = self.view.as_mut() {
            v.toggle_search();
        }
    }
    fn search_bar(&mut self, ui: &mut egui::Ui) {
        if let Some(v) = self.view.as_mut() {
            v.search_bar(ui);
        }
    }
    fn busy(&self) -> bool {
        self.working()
    }
    fn undo(&mut self) {}
    fn redo(&mut self) {}

    fn edit_bar(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) -> Option<FileAction> {
        let accent = cx.accent;
        let mut action = self.first_action.take();
        let out = egui::ScrollArea::horizontal().id_salt("scan_tools").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if chrome::tool(ui, "screenshot", "Camera", false, accent).clicked() {
                    action = Some(FileAction::TakePhoto);
                }
                if chrome::tool(ui, "picture", "Import", false, accent).on_hover_text("Saved pictures or PDFs").clicked() {
                    action = Some(FileAction::PickScanFiles);
                }
                chrome::divider(ui);
                let look = self.prefs.look.clone();
                let mut pick_look = None;
                chrome::tool_menu(ui, "colors", "Look", accent, |ui| {
                    for l in ScanLook::ALL {
                        let label = if look == l.label() { format!("• {}", l.label()) } else { l.label().to_owned() };
                        if chrome::menu_item(ui, &label) {
                            pick_look = Some(l.label().to_owned());
                            ui.close();
                        }
                    }
                });
                let size = self.prefs.size.clone();
                let mut pick_size = None;
                chrome::tool_menu(ui, "size", "Size", accent, |ui| {
                    let dot = |on: bool, t: &str| if on { format!("• {t}") } else { t.to_owned() };
                    if chrome::menu_item(ui, &dot(size == "auto", "Automatic (by shape)")) {
                        pick_size = Some("auto".to_owned());
                        ui.close();
                    }
                    for s in scan::SIZES {
                        if chrome::menu_item(ui, &dot(size == s.name, s.name)) {
                            pick_size = Some(s.name.to_owned());
                            ui.close();
                        }
                    }
                    if chrome::menu_item(ui, &dot(size == "as-shot", "As photographed")) {
                        pick_size = Some("as-shot".to_owned());
                        ui.close();
                    }
                });
                let bg = self.prefs.background;
                let mut pick_bg = None;
                chrome::tool_menu(ui, "pageColor", "Background", accent, |ui| {
                    ui.label(egui::RichText::new("Paper becomes this solid color").weak());
                    for (name, c) in BACKGROUNDS {
                        let label = if bg == c { format!("• {name}") } else { name.to_owned() };
                        let resp = ui.add(
                            egui::Button::new(label).min_size(egui::vec2(ui.available_width(), 40.0)),
                        );
                        // Paint the swatch (the UI font has no filled-square glyph).
                        let r = resp.rect;
                        let sw = egui::Rect::from_center_size(
                            egui::pos2(r.right() - 22.0, r.center().y),
                            egui::vec2(24.0, 24.0),
                        );
                        let p = ui.painter();
                        p.rect_filled(sw, 4.0, egui::Color32::from_rgb(c[0], c[1], c[2]));
                        p.rect_stroke(
                            sw,
                            4.0,
                            egui::Stroke::new(1.0, egui::Color32::from_gray(120)),
                            egui::StrokeKind::Inside,
                        );
                        if resp.clicked() {
                            pick_bg = Some(c);
                            ui.close();
                        }
                    }
                });
                let ocr_on = self.prefs.ocr;
                if chrome::tool(ui, "alignText", if ocr_on { "OCR on" } else { "OCR off" }, ocr_on, accent)
                    .on_hover_text("Recognize the text after each photo")
                    .clicked()
                {
                    self.set_prefs(|p| p.ocr = !p.ocr);
                }
                chrome::divider(ui);
                if chrome::tool(ui, "deleteTable", "Delete page", false, accent).clicked() && self.waiting == 0 {
                    let at = self.position().0;
                    if self.delete_page(at) {
                        self.saved = false;
                        self.card_stale = true;
                        self.auto_format();
                        self.rebuild_view();
                        self.note = Some(format!("Page {} deleted", at + 1));
                    }
                }
                let name = self.name.clone();
                let empty = self.pages().is_empty();
                let mut retry = None;
                chrome::tool_menu(ui, "save", "Save", accent, |ui| {
                    if chrome::menu_item(ui, &format!("Save as {name}")) {
                        action = Some(if empty { FileAction::Status("Nothing scanned yet".into()) } else { FileAction::Save });
                        ui.close();
                    }
                    ui.separator();
                    if chrome::menu_item(ui, "Retry scan (clean the pages again)") {
                        retry = Some(true);
                        ui.close();
                    }
                    if chrome::menu_item(ui, "Retry OCR (read the text again)") {
                        retry = Some(false);
                        ui.close();
                    }
                });
                match retry {
                    Some(true) if !self.shots.is_empty() => self.retry_scan(),
                    Some(false) if !self.shots.is_empty() => self.retry_ocr(),
                    Some(_) => self.note = Some("Nothing scanned yet".into()),
                    None => {}
                }
                if let Some(l) = pick_look {
                    self.set_prefs(|p| p.look = l);
                }
                if let Some(s) = pick_size {
                    self.set_prefs(|p| p.size = s);
                }
                if let Some(c) = pick_bg {
                    self.set_prefs(|p| p.background = c);
                }
            });
        });
        chrome::scroll_hints(ui, &out);
        action
    }

    fn picked_image(&mut self, path: &str) {
        let read = std::fs::read(path);
        // A camera shot (files/scan/photo-…) is the app's own temporary copy: the bytes are kept
        // in memory from here on, so the file goes (it would pile up otherwise). An import comes
        // through the one cache file (files/scan/import-cache), which is emptied, not removed:
        // Java copies the next picked file over it.
        let p = path.replace('\\', "/");
        if p.contains("/scan/photo-") {
            let _ = std::fs::remove_file(path);
        } else if p.ends_with("/scan/import-cache") {
            let _ = std::fs::File::create(path);
        }
        match read {
            Ok(bytes) => {
                let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "photo.jpg".into());
                self.shots.push(Shot::new(&name, bytes));
                self.saved = false;
                self.process(false);
            }
            Err(e) => self.note = Some(format!("Couldn't read that file: {e}")),
        }
    }

    fn intercept_save(&mut self) -> bool {
        // A page whose text is still being read would be saved without it.
        if self.working() {
            self.note = Some("Still reading the text: Save when the scanner line is done".into());
            return true;
        }
        if self.vcf && (self.card_reading || self.card_stale || self.contact.is_none()) {
            self.note = Some("Still reading the card: Save in a moment".into());
            return true;
        }
        false
    }
    fn can_save_in_place(&self) -> bool {
        // Only when the user chose to replace the original (same format).
        self.replace && self.can_replace()
    }
    fn default_ext(&self) -> &'static str {
        self.format().2
    }
    fn write_to(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let bytes = match self.format().3 {
            None if self.vcf => self.contact_to_save().ok_or("the card hasn't been read yet")?.to_vcard().into_bytes(),
            None => self.pdf_bytes()?,
            Some(f) => export_scan(&self.pages(), f, self.stem.trim()).map_err(|e| e.to_string())?,
        };
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;
        Ok(Vec::new())
    }
    fn mark_saved(&mut self, name: &str, _path: &Path) {
        self.saved = true;
        if name != self.name {
            // Android's save screen may have changed the name (a number for a name in use).
            self.stem = stem_of(name).to_owned();
            self.stem_edited = true;
            self.name = name.to_owned();
        }
    }
    fn export_pdf(&mut self, path: &Path) -> Result<(), String> {
        let bytes = self.pdf_bytes()?;
        std::fs::write(path, bytes).map_err(|e| e.to_string())
    }
    fn info_line(&mut self) -> String {
        let n = self.pages().len();
        format!("{} · {n} page{}", self.name, if n == 1 { "" } else { "s" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate_pdf::scan::PageSize;

    #[test]
    fn dates_are_right() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_806), (2026, 12, 19));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    fn page(tag: u8) -> ScannedPage {
        ScannedPage { pdf: vec![tag], size_name: "Letter", width_pt: 612.0, height_pt: 792.0, edges_found: true }
    }

    #[test]
    fn deleting_pages_across_photos_and_pdfs() {
        let mut s = ScanScreen::new();
        let mut photo = Shot::new("a.jpg", vec![0xFF, 0xD8]);
        photo.pages = Some(vec![page(1)]);
        let mut pdf = Shot::new("b.pdf", b"%PDF-1.7".to_vec());
        assert!(pdf.pdf && !photo.pdf);
        pdf.pages = Some(vec![page(2), page(3), page(4)]);
        s.shots = vec![photo, pdf];
        let tags = |s: &ScanScreen| s.pages().iter().map(|p| p.pdf[0]).collect::<Vec<_>>();
        assert_eq!(tags(&s), [1, 2, 3, 4]);
        assert_eq!(s.locate(2), Some((1, 1)));
        assert!(s.delete_page(2));
        assert_eq!(tags(&s), [1, 2, 4]);
        // Redoing the PDF (a setting changed) keeps the deleted page out.
        s.shots[1].pages = Some(vec![page(2), page(3), page(4)]);
        assert_eq!(tags(&s), [1, 2, 4]);
        assert!(s.delete_page(0));
        assert_eq!(s.shots.len(), 1);
        assert!(s.delete_page(0) && s.delete_page(0));
        assert!(s.shots.is_empty() && !s.delete_page(0));
    }

    #[test]
    fn the_beam_only_reaches_the_bottom_when_the_page_is_done() {
        assert_eq!(beam_fraction(0.0, 8.0), 0.0);
        assert!((beam_fraction(4.0, 8.0) - 0.45).abs() < 1e-6);
        assert!((beam_fraction(8.0, 8.0) - 0.9).abs() < 1e-6);
        let mut last = 0.0;
        for s in [9.0, 12.0, 20.0, 60.0, 600.0] {
            let f = beam_fraction(s, 8.0);
            assert!(f > last && f < 0.98, "{s}: {f}");
            last = f;
        }
    }

    #[test]
    fn prefs_map_to_options() {
        let p = Prefs { look: "Gray".into(), background: [1, 2, 3], size: "A4".into(), ..Prefs::default() };
        let o = p.options();
        assert_eq!(o.look, ScanLook::Gray);
        assert_eq!(o.background, [1, 2, 3]);
        assert!(matches!(o.size, SizeChoice::Fixed(PageSize { name: "A4", .. })));
        assert_eq!(Prefs { size: "nonsense".into(), ..Prefs::default() }.options().size, SizeChoice::Auto);
    }

    /// The whole business card path on a real photo: straighten, recognize, read the card.
    /// `DS_CARD_PHOTO=<photo> cargo test --lib -- --ignored business_card --nocapture`
    /// (`DS_CARD_OUT=<file.vcf>` also writes the contact card).
    #[test]
    #[ignore = "manual: needs a photo of a business card in DS_CARD_PHOTO and the OCR models"]
    fn business_card_photo_to_contact() {
        let path = std::env::var("DS_CARD_PHOTO").expect("DS_CARD_PHOTO");
        let bytes = std::fs::read(&path).unwrap();
        let (mut pages, read) = clean_one("card.jpg", &bytes, false, &Prefs::default().options(), true).unwrap();
        println!("page: {} ({:.0} x {:.0} pt), edges found: {}", pages[0].size_name, pages[0].width_pt, pages[0].height_pt, pages[0].edges_found);
        crate::ocr_models::ensure().unwrap();
        for i in read {
            let (pdf, words) = recognize(pages[i].pdf.clone()).unwrap();
            println!("page {i}: {words} words");
            if let Some(pdf) = pdf {
                pages[i].pdf = pdf;
            }
        }
        for l in scan_card::read_card(&pages[0]).unwrap().lines {
            println!("  line {:>5.1}pt  {}", l.size, l.text);
        }
        let r = read_contact(pages.into_iter().map(|p| (p, Some(bytes.clone()))).collect()).unwrap();
        println!("barcodes: {}", r.barcodes);
        let mut shown = r.contact.clone();
        shown.photo = None;
        println!("{}", shown.to_vcard());
        if let Ok(out) = std::env::var("DS_CARD_OUT") {
            std::fs::write(out, r.contact.to_vcard()).unwrap();
        }
        assert!(!r.contact.is_empty());
    }
}
