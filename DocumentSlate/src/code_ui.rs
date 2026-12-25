//! Word Slate's code mode: source files (.json, .py, .ps1, .bat…) open as text with syntax
//! colors, a monospace font and line numbers, instead of as a laid-out document.
//!
//! - Saving is byte-exact: an unchanged file is written back as the very bytes it came from, and
//!   an edited one keeps its encoding (UTF-8, BOM, UTF-16, Windows-1252) and line endings.
//! - The toolbar follows Notepad++: undo/redo, indent/outdent, comment, change case, find and
//!   replace (match case, regular expressions), go to line, word wrap, show whitespace, language,
//!   line endings and encoding.
//! - Typing keeps the indentation (tabs or spaces, as the file already uses), adds a step after
//!   an opening bracket, and the bracket next to the cursor and its partner are highlighted.
//! - A code/document switch in the top bar (lib.rs) moves the same file between this view and
//!   Word Slate's document view.

pub mod syntax;
pub mod text;

use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use serde::{Deserialize, Serialize};

use crate::chrome;
use crate::doc_screen::{DocScreen, ScreenCtx};
use crate::edit_bar::FileAction;
use crate::theme::Tool;
use syntax::{Lang, Tok};
use text::{Case, Encoding, Eol, Indent};

/// File types that open in code mode by default: every language the highlighter knows except
/// the document-like ones (Markdown, HTML and plain text open as documents).
pub fn opens_as_code(name: &str) -> bool {
    syntax::for_name(name).is_some_and(|l| !matches!(l.name, "Markdown" | "HTML" | "Plain text"))
}

/// Can this file be shown in code mode at all (it's text)?
pub fn can_show_as_code(bytes: &[u8]) -> bool {
    !bytes.is_empty() && text::is_text(bytes)
}



/// View settings kept between files (`code-prefs.json` in the app folder).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct Prefs {
    wrap: bool,
    whitespace: bool,
    size: f32,
    /// Language picked by hand for a file name.
    langs: Vec<(String, String)>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { wrap: true, whitespace: false, size: 14.0, langs: Vec::new() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Edit,
    Find,
    View,
    File,
}

const TABS: [(Tab, &str, &str); 4] =
    [(Tab::Edit, "pencil", "Edit"), (Tab::Find, "find", "Find"), (Tab::View, "lineNumbers", "View"), (Tab::File, "file", "File")];

/// One undo step: the text and the selection (byte offsets) before a change.
struct Snap {
    text: String,
    sel: (usize, usize),
}

#[derive(Default)]
struct Find {
    query: String,
    with: String,
    match_case: bool,
    regex: bool,
    hits: Vec<(usize, usize)>,
    current: usize,
    error: Option<String>,
    /// What `hits` was computed for: (query, case, regex, text generation).
    searched: Option<(String, bool, bool, u64)>,
    /// Changes whenever `hits`/`current` change (part of the layout cache key).
    version: u64,
}

/// The colored layout of the text, cached between frames.
#[derive(Default)]
struct Painted {
    text: String,
    lang: &'static str,
    spans: Vec<(Range<usize>, Tok)>,
    lines: usize,
    key: u64,
    job: Option<LayoutJob>,
}

pub struct CodeScreen {
    name: String,
    /// The file's bytes as opened or last saved (written back as they are while nothing changed).
    original: Vec<u8>,
    saved_text: String,
    saved_format: (Encoding, Eol),
    text: String,
    /// The text as of the end of the last frame (the "before" of the next undo step).
    shadow: String,
    encoding: Encoding,
    eol: Eol,
    mixed_eol: bool,
    lossy: bool,
    lang: &'static Lang,
    indent: Indent,
    editing: bool,
    dirty: bool,
    version: u64,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    last_edit: f64,
    coalescing: bool,
    edit_id: egui::Id,
    scroll_salt: u64,
    painted: Painted,
    prefs: Prefs,
    prefs_path: Option<PathBuf>,
    tab: Tab,
    find: Find,
    search_open: bool,
    focus_search: bool,
    goto_open: bool,
    goto: String,
    focus_goto: bool,
    /// Selection (byte offsets) to put into the editor next frame.
    pending_sel: Option<(usize, usize)>,
    /// Scroll this byte offset into view next frame.
    scroll_to: Option<usize>,
    /// Touch scrolling while the keyboard is up: the offset to set next frame.
    pending_scroll: Option<egui::Vec2>,
    /// Current selection (byte offsets, sorted) and the cursor end.
    sel: (usize, usize),
    cursor: usize,
    tapped: bool,
    scrolled: bool,
    offset: egui::Vec2,
    view_h: f32,
    content_h: f32,
    notice: Option<String>,
    status: Option<String>,
}

impl CodeScreen {
    pub fn open(name: &str, bytes: &[u8]) -> Self {
        let d = text::decode(bytes);
        let lang = syntax::for_name(name).unwrap_or_else(syntax::plain);
        let indent = text::detect_indent(&d.text);
        let mut notes = Vec::new();
        if d.mixed_eol {
            notes.push(format!("This file mixes line endings: an edited save uses {} everywhere.", d.eol.label()));
        }
        if d.encoding == Encoding::Windows1252 {
            notes.push("Not UTF-8: opened as Windows-1252 and saved the same way.".to_owned());
        }
        if d.lossy {
            notes.push(format!("Some bytes aren't valid {}: an edited save replaces them.", d.encoding.label()));
        }
        let id = crate::doc_screen::next_scroll_id();
        Self {
            name: name.to_owned(),
            original: bytes.to_vec(),
            saved_text: d.text.clone(),
            saved_format: (d.encoding, d.eol),
            shadow: d.text.clone(),
            text: d.text,
            encoding: d.encoding,
            eol: d.eol,
            mixed_eol: d.mixed_eol,
            lossy: d.lossy,
            lang,
            indent,
            editing: false,
            dirty: false,
            version: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: f64::NEG_INFINITY,
            coalescing: false,
            edit_id: egui::Id::unique(("code-edit", id)),
            scroll_salt: id,
            painted: Painted::default(),
            prefs: Prefs::default(),
            prefs_path: None,
            tab: Tab::Edit,
            find: Find::default(),
            search_open: false,
            focus_search: false,
            goto_open: false,
            goto: String::new(),
            focus_goto: false,
            pending_sel: None,
            scroll_to: None,
            pending_scroll: None,
            sel: (0, 0),
            cursor: 0,
            tapped: false,
            scrolled: false,
            offset: egui::Vec2::ZERO,
            view_h: 1.0,
            content_h: 1.0,
            notice: (!notes.is_empty()).then(|| notes.join(" ")),
            status: None,
        }
    }

    /// The file's bytes as opened or last saved (for switching to the document view).
    pub fn file_bytes(&self) -> &[u8] {
        &self.original
    }

    /// Bytes for the text as it is now, in the file's encoding and line endings. Unchanged: the
    /// original bytes, exactly.
    pub fn current_bytes(&self) -> (Vec<u8>, usize) {
        if !self.dirty {
            return (self.original.clone(), 0);
        }
        text::encode(&self.text, self.encoding, self.eol)
    }

    // ---- prefs ------------------------------------------------------------------------------

    fn load_prefs(&mut self, scratch: &Path) {
        if self.prefs_path.is_some() {
            return;
        }
        let path = scratch.join("code-prefs.json");
        self.prefs = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        self.prefs.size = self.prefs.size.clamp(9.0, 28.0);
        if let Some(lang) = self.prefs.langs.iter().find(|(n, _)| *n == self.name).and_then(|(_, l)| syntax::by_name(l)) {
            self.lang = lang;
        }
        self.prefs_path = Some(path);
    }

    fn save_prefs(&self) {
        if let Some(p) = &self.prefs_path {
            if let Ok(b) = serde_json::to_vec_pretty(&self.prefs) {
                if let Err(e) = std::fs::write(p, b) {
                    log::warn!("code prefs: {e}");
                }
            }
        }
    }

    fn set_lang(&mut self, lang: &'static Lang) {
        self.lang = lang;
        self.prefs.langs.retain(|(n, _)| *n != self.name);
        if syntax::for_name(&self.name).map(|l| l.name) != Some(lang.name) {
            self.prefs.langs.push((self.name.clone(), lang.name.to_owned()));
            if self.prefs.langs.len() > 200 {
                self.prefs.langs.remove(0);
            }
        }
        self.save_prefs();
    }

    // ---- changes and undo ---------------------------------------------------------------------

    fn changed(&mut self) {
        self.version += 1;
        self.dirty = self.text != self.saved_text || (self.encoding, self.eol) != self.saved_format;
    }

    fn push_undo(&mut self, before: String, sel: (usize, usize), coalesce: bool, now: f64) {
        let merge = coalesce && self.coalescing && now - self.last_edit < 1.0 && !self.undo.is_empty();
        if !merge {
            self.undo.push(Snap { text: before, sel });
            let cap = if self.text.len() > 1_000_000 { 20 } else { 300 };
            if self.undo.len() > cap {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = now;
        self.coalescing = coalesce;
    }

    /// A toolbar edit: new text, select `sel` (bytes).
    fn apply(&mut self, new_text: String, sel: (usize, usize), now: f64) {
        if new_text == self.text {
            self.pending_sel = Some(sel);
            return;
        }
        let before = std::mem::replace(&mut self.text, new_text);
        let old_sel = self.sel;
        self.push_undo(before, old_sel, false, now);
        self.shadow = self.text.clone();
        self.pending_sel = Some(sel);
        self.scroll_to = Some(sel.1);
        self.changed();
    }

    fn step_history(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(s) = from.pop() else { return };
        let cur = std::mem::replace(&mut self.text, s.text);
        to.push(Snap { text: cur, sel: self.sel });
        self.shadow = self.text.clone();
        let at = s.sel.0.min(self.text.len());
        let at = (0..=at).rev().find(|&i| self.text.is_char_boundary(i)).unwrap_or(0);
        self.pending_sel = Some((at, at));
        self.scroll_to = Some(at);
        self.coalescing = false;
        self.changed();
    }

    // ---- toolbar operations ---------------------------------------------------------------------

    fn now(ui: &egui::Ui) -> f64 {
        ui.input(|i| i.time)
    }

    fn indent_op(&mut self, out: bool, now: f64) {
        let (a, b) = self.sel;
        let e = text::indent_lines(&self.text, a, b, self.indent, out);
        self.apply(e.text, e.sel, now);
    }

    fn comment_op(&mut self, now: f64) {
        let (a, b) = self.sel;
        match text::toggle_comment(&self.text, a, b, self.lang.comment_prefix, self.lang.comment_wrap) {
            Some(e) => self.apply(e.text, e.sel, now),
            None => self.status = Some(format!("{} has no comments", self.lang.name)),
        }
    }

    fn case_op(&mut self, case: Case, now: f64) {
        let (a, b) = self.sel;
        let e = text::change_case(&self.text, a, b, case);
        self.apply(e.text, e.sel, now);
    }

    fn select_all(&mut self) {
        self.pending_sel = Some((0, self.text.len()));
    }

    fn go_to_line(&mut self) {
        let Ok(n) = self.goto.trim().parse::<usize>() else {
            self.status = Some("Type a line number".into());
            return;
        };
        let at = text::line_start(&self.text, n);
        self.pending_sel = Some((at, at));
        self.scroll_to = Some(at);
        self.goto_open = false;
    }

    fn refresh_find(&mut self) {
        let key = (self.find.query.clone(), self.find.match_case, self.find.regex, self.version);
        if self.find.searched.as_ref() == Some(&key) {
            return;
        }
        match text::find_all(&self.text, &self.find.query, self.find.match_case, self.find.regex) {
            Ok(h) => {
                self.find.hits = h;
                self.find.error = None;
            }
            Err(e) => {
                self.find.hits.clear();
                self.find.error = Some(e);
            }
        }
        // The first match at or after the cursor.
        self.find.current = self.find.hits.iter().position(|h| h.0 >= self.sel.0).unwrap_or(0);
        self.find.searched = Some(key);
        self.find.version += 1;
    }

    fn step_find(&mut self, delta: isize) {
        self.refresh_find();
        let n = self.find.hits.len();
        if n == 0 {
            return;
        }
        // From the cursor: Next = the first match after the selection, Prev = the last before it.
        let cur = self.find.hits.get(self.find.current).copied();
        let on_match = cur.is_some_and(|h| h == self.sel);
        self.find.current = if on_match {
            ((self.find.current as isize + delta).rem_euclid(n as isize)) as usize
        } else if delta > 0 {
            self.find.hits.iter().position(|h| h.0 >= self.sel.1.max(self.sel.0)).unwrap_or(0)
        } else {
            self.find.hits.iter().rposition(|h| h.1 <= self.sel.0).unwrap_or(n - 1)
        };
        self.find.version += 1;
        let h = self.find.hits[self.find.current];
        self.pending_sel = Some(h);
        self.scroll_to = Some(h.0);
    }

    fn replace_one(&mut self, now: f64) {
        self.refresh_find();
        let Some(&h) = self.find.hits.get(self.find.current) else { return };
        if h != self.sel {
            // First press selects the match; the next one replaces it.
            self.pending_sel = Some(h);
            self.scroll_to = Some(h.0);
            return;
        }
        let with = if self.find.regex { text::regex_replacement(&self.text, h, &self.find.query, &self.find.with, self.find.match_case) } else { self.find.with.clone() };
        let new_text = format!("{}{}{}", &self.text[..h.0], with, &self.text[h.1..]);
        let after = h.0 + with.len();
        self.apply(new_text, (after, after), now);
        self.refresh_find();
        self.step_find(1);
    }

    fn replace_everything(&mut self, now: f64) {
        match text::replace_all(&self.text, &self.find.query, &self.find.with, self.find.match_case, self.find.regex) {
            Ok((t, n)) => {
                if n > 0 {
                    let at = self.sel.0.min(t.len());
                    let at = (0..=at).rev().find(|&i| t.is_char_boundary(i)).unwrap_or(0);
                    self.apply(t, (at, at), now);
                }
                self.status = Some(match n {
                    0 => "No matches".to_owned(),
                    1 => "Replaced 1 match".to_owned(),
                    n => format!("Replaced {n} matches"),
                });
            }
            Err(e) => self.status = Some(e),
        }
    }

    /// "Ln 12, Col 5 · Python · 4 spaces · CRLF · UTF-8"
    fn status_line(&self) -> String {
        let at = self.cursor.min(self.text.len());
        let line = text::line_of(&self.text, at);
        let col = self.text[..at].rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        let sel = if self.sel.1 > self.sel.0 { format!(" ({} selected)", self.text[self.sel.0..self.sel.1].chars().count()) } else { String::new() };
        format!("Ln {line}, Col {col}{sel} · {} · {} · {} · {}", self.lang.name, self.indent.label(), self.eol.label(), self.encoding.label())
    }

    // ---- keyboard -------------------------------------------------------------------------------

    /// Keys code mode handles itself before the text box sees them: undo/redo shortcuts, Enter
    /// (keeps the indent), Tab / Shift+Tab (indent), closing brackets on an empty line (dedent).
    fn pre_keys(&mut self, ui: &egui::Ui) {
        enum K {
            Undo,
            Redo,
            Enter,
            Tab,
            Outdent,
            Close(String),
        }
        let mut keys = Vec::new();
        ui.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key { key: egui::Key::Z, pressed: true, modifiers, .. } if modifiers.command => {
                    keys.push(if modifiers.shift { K::Redo } else { K::Undo });
                    false
                }
                egui::Event::Key { key: egui::Key::Y, pressed: true, modifiers, .. } if modifiers.command => {
                    keys.push(K::Redo);
                    false
                }
                egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if !modifiers.command && !modifiers.alt => {
                    keys.push(K::Enter);
                    false
                }
                egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } => {
                    keys.push(if modifiers.shift { K::Outdent } else { K::Tab });
                    false
                }
                egui::Event::Text(t) if t == "}" || t == "]" || t == ")" => {
                    keys.push(K::Close(t.clone()));
                    false
                }
                _ => true,
            })
        });
        let now = Self::now(ui);
        for k in keys {
            let (a, b) = self.pending_sel.unwrap_or(self.sel);
            match k {
                K::Undo => self.step_history(true),
                K::Redo => self.step_history(false),
                K::Enter => {
                    let (ins, cur) = text::newline_at(&self.text, a, self.indent, self.lang.colon_opens);
                    let t = format!("{}{}{}", &self.text[..a], ins, &self.text[b..]);
                    self.type_text(t, a + cur, now);
                }
                K::Tab if self.text[a..b].contains('\n') => self.indent_op(false, now),
                K::Tab => {
                    let unit = self.indent.unit();
                    let t = format!("{}{}{}", &self.text[..a], unit, &self.text[b..]);
                    self.type_text(t, a + unit.len(), now);
                }
                K::Outdent => self.indent_op(true, now),
                K::Close(c) => {
                    let (from, to) = if a == b { text::dedent_for_close(&self.text, a, self.indent).unwrap_or((a, b)) } else { (a, b) };
                    let t = format!("{}{}{}", &self.text[..from], c, &self.text[to..]);
                    self.type_text(t, from + c.len(), now);
                }
            }
        }
    }

    /// Typing done by `pre_keys`: one undo step per burst, like ordinary typing.
    fn type_text(&mut self, new_text: String, cursor: usize, now: f64) {
        let before = std::mem::replace(&mut self.text, new_text);
        let old_sel = self.sel;
        self.push_undo(before, old_sel, true, now);
        self.shadow = self.text.clone();
        self.pending_sel = Some((cursor, cursor));
        self.sel = (cursor, cursor);
        self.changed();
    }

    // ---- drawing ----------------------------------------------------------------------------

    fn find_active(&self) -> bool {
        (self.editing && self.tab == Tab::Find) || (!self.editing && self.search_open)
    }

    fn editor(&mut self, ui: &mut egui::Ui, dark: bool) {
        let ctx = ui.ctx().clone();
        let touch = ui.input(|i| i.has_touch_screen());
        let focused = ctx.memory(|m| m.has_focus(self.edit_id));
        if self.editing && focused {
            self.pre_keys(ui);
        }
        if let Some((a, b)) = self.pending_sel.take() {
            let mut state = egui::TextEdit::load_state(&ctx, self.edit_id).unwrap_or_default();
            let (ca, cb) = (text::char_at(&self.text, a), text::char_at(&self.text, b));
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(ca), CCursor::new(cb))));
            egui::TextEdit::store_state(&ctx, self.edit_id, state);
            self.sel = (a, b);
            self.cursor = b;
        }
        if self.find_active() {
            self.refresh_find();
        }

        let pal = Palette::new(dark);
        let font = egui::FontId::monospace(self.prefs.size);
        let row_h = ctx.fonts_mut(|f| f.row_height(&font));
        let digits = self.painted.lines.max(1).to_string().len().max(2) as f32;
        let char_w = ctx.fonts_mut(|f| f.glyph_width(&font, '0'));
        let gutter_w = (digits * char_w + 14.0).ceil();
        let wrap = self.prefs.wrap;
        let show_ws = self.prefs.whitespace;
        let lang = self.lang;
        let brackets = self.brackets();
        let (hits, current) = if self.find_active() { (self.find.hits.as_slice(), Some(self.find.current)) } else { (&[][..], None) };
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (dark, show_ws, self.prefs.size.to_bits(), brackets, hits.len(), current, self.find.version, self.find_active()).hash(&mut h);
            h.finish()
        };

        let mut scroll = if wrap { egui::ScrollArea::vertical() } else { egui::ScrollArea::both() }
            .id_salt(("code-scroll", self.scroll_salt))
            .auto_shrink([false, false]);
        if let Some(o) = self.pending_scroll.take() {
            scroll = scroll.scroll_offset(o);
        }
        let editing = self.editing;
        let edit_id = self.edit_id;
        let accent = ui.visuals().selection.bg_fill;
        let scroll_to = self.scroll_to.take();
        let text = &mut self.text;
        let painted = &mut self.painted;
        let mut out_info = None;
        let mut drag = egui::Vec2::ZERO;
        let mut tap = false;
        let mut placed: Option<(usize, bool)> = None;
        // Where a long press or double tap was (opens the Cut / Copy / Paste menu there), and the
        // selection as a dragged handle leaves it.
        let mut menu_at: Option<egui::Pos2> = None;
        let mut stretched: Option<(usize, usize)> = None;
        // Touch with the keyboard up: the scroll catcher below sits over the text box, and egui
        // would drop the focus (closing the keyboard) on any press the text box doesn't get.
        // The catcher's taps place the caret instead, so keep the focus while the editor draws.
        let keep_focus = touch && editing && focused;
        let surrender = ctx.options(|o| o.input_options.surrender_focus_on);
        if keep_focus {
            ctx.options_mut(|o| o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never);
        }
        let area = scroll.show(ui, |ui| {
            let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_w: f32| {
                let s = buf.as_str();
                if painted.text != s || painted.lang != lang.name {
                    painted.spans = syntax::highlight(lang, s);
                    painted.lines = s.bytes().filter(|&b| b == b'\n').count() + 1;
                    painted.text = s.to_owned();
                    painted.lang = lang.name;
                    painted.job = None;
                }
                if painted.job.is_none() || painted.key != key {
                    painted.job = Some(build_job(s, &painted.spans, hits, current, brackets, &pal, &font, show_ws));
                    painted.key = key;
                }
                let mut job = painted.job.clone().unwrap_or_default();
                job.wrap.max_width = if wrap { wrap_w } else { f32::INFINITY };
                ui.fonts_mut(|f| f.layout_job(job))
            };
            let edit = egui::TextEdit::multiline(text)
                .id(edit_id)
                .font(font.clone())
                .code_editor()
                .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: (gutter_w + 6.0).min(120.0) as i8, right: 8, top: 6, bottom: 40 }))
                .desired_width(if wrap { ui.available_width() } else { f32::INFINITY })
                .desired_rows(1)
                .interactive(editing)
                .layouter(&mut layouter);
            let out = edit.show(ui);
            let galley_pos = out.galley_pos;
            // Where a tap at `p` puts the caret (a char index).
            let char_at_pos = |p: egui::Pos2| -> usize { out.galley.cursor_from_pos(p - galley_pos).index.0 };
            // Where its pop-up goes: by the word itself, the finger may be a line below the last one.
            let by_word = |p: egui::Pos2, c: usize| egui::pos2(p.x, out.galley.pos_from_cursor(CCursor::new(c)).translate(galley_pos.to_vec2()).center().y);
            // Touch: egui focuses an unfocused text box on a tap without placing the caret (it
            // lands at the end of the file), so place it here.
            if touch && editing && !focused && (out.response.clicked() || out.response.long_touched()) {
                if let Some(p) = out.response.interact_pointer_pos() {
                    let word = out.response.long_touched();
                    let c = char_at_pos(p);
                    placed = Some((c, word));
                    menu_at = word.then(|| by_word(p, c));
                }
            }
            // Scroll a found line / go-to target into view.
            if let Some(b) = scroll_to {
                let c = text::char_at(text, b.min(text.len()));
                let r = out.galley.pos_from_cursor(CCursor::new(c)).translate(galley_pos.to_vec2());
                ui.scroll_to_rect(r.expand2(egui::vec2(gutter_w + 20.0, row_h * 2.0)), Some(egui::Align::Center));
            }
            // Gutter with line numbers, pinned to the left edge of the view.
            let clip = ui.clip_rect();
            let g = egui::Rect::from_min_max(egui::pos2(clip.left(), clip.top()), egui::pos2(clip.left() + gutter_w, clip.bottom()));
            let p = ui.painter();
            p.rect_filled(g, 0.0, pal.gutter_bg);
            let cur_line = text::line_of(text, out.cursor_range.map_or(0, |r| text::byte_at(text, r.primary.index.0)));
            let mut line = 1;
            for (i, row) in out.galley.rows.iter().enumerate() {
                let starts = i == 0 || out.galley.rows[i - 1].ends_with_newline;
                let y = galley_pos.y + row.pos.y;
                if starts {
                    if y + row_h >= clip.top() && y <= clip.bottom() {
                        let color = if line == cur_line && editing { pal.text } else { pal.gutter_fg };
                        p.text(egui::pos2(g.right() - 7.0, y), egui::Align2::RIGHT_TOP, line.to_string(), font.clone(), color);
                    }
                    line += 1;
                }
                if y > clip.bottom() {
                    break;
                }
            }
            p.line_segment([g.right_top(), g.right_bottom()], egui::Stroke::new(1.0, pal.gutter_line));
            // Touch: while the keyboard is up, a drag scrolls (the text box would select instead).
            // It also takes the taps (it sits on top): one places the caret, two select a word.
            if touch && editing && ctx.memory(|m| m.has_focus(edit_id)) {
                let d = ui.interact(clip, edit_id.with("touch-scroll"), egui::Sense::click_and_drag());
                if d.dragged() {
                    drag = d.drag_delta();
                }
                let word = d.double_clicked() || d.long_touched();
                if d.clicked() || word {
                    if let Some(p) = d.interact_pointer_pos() {
                        let c = char_at_pos(p);
                        placed = Some((c, word));
                        menu_at = word.then(|| by_word(p, c));
                    }
                }
                // Two round handles under the ends of the selection: a drag elsewhere scrolls,
                // so these are how it grows.
                if let Some(r) = out.cursor_range.filter(|r| !r.is_empty()) {
                    let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
                    let knobs = [a, b].map(|c| out.galley.pos_from_cursor(CCursor::new(c)).translate(galley_pos.to_vec2()).center_bottom() + egui::vec2(0.0, 11.0));
                    for (which, c) in [(0usize, a), (1usize, b)] {
                        let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(galley_pos.to_vec2());
                        let knob = knobs[which];
                        if !clip.expand(12.0).contains(knob) {
                            continue;
                        }
                        ui.painter().line_segment([at.center_top(), at.center_bottom()], egui::Stroke::new(2.0, accent));
                        ui.painter().circle_filled(knob, 9.0, accent);
                        let h = ui.interact(crate::clip::handle_hit(knob, Some(knobs[1 - which]), 40.0), edit_id.with(("sel-handle", which)), egui::Sense::drag());
                        if let Some(p) = crate::clip::handle_aim(&h, at.center()).filter(|_| h.dragged()) {
                            // The ends don't cross.
                            let c = char_at_pos(p);
                            stretched = Some(if which == 0 { (c.min(b - 1), b) } else { (a, c.max(a + 1)) });
                        }
                        if h.drag_stopped() {
                            menu_at = Some(at.center());
                        }
                    }
                }
            }
            if !editing {
                tap = ui.interact(clip, edit_id.with("tap"), egui::Sense::click()).clicked();
            }
            out_info = Some((out.response.changed(), out.cursor_range));
        });
        if keep_focus {
            ctx.options_mut(|o| o.input_options.surrender_focus_on = surrender);
        }
        if drag != egui::Vec2::ZERO {
            self.pending_scroll = Some((area.state.clamped_offset() - drag).max(egui::Vec2::ZERO));
            ctx.request_repaint();
        }
        self.tapped |= tap;
        if let Some(p) = menu_at {
            crate::clip::open_box_bar(self.edit_id, p);
        }
        if let Some((a, b)) = stretched {
            self.pending_sel = Some((text::byte_at(&self.text, a), text::byte_at(&self.text, b)));
            ctx.request_repaint();
        }
        if let Some((c, word)) = placed {
            let at = text::byte_at(&self.text, c);
            self.pending_sel = Some(if word { text::word_at(&self.text, at) } else { (at, at) });
            ctx.memory_mut(|m| m.request_focus(self.edit_id));
            crate::clip::text_tapped();
            ctx.request_repaint();
        }
        let off = area.state.clamped_offset();
        self.scrolled = (off - self.offset).length() > 0.5;
        self.offset = off;
        let new_h = area.inner_rect.height().max(1.0);
        // The keyboard came up (the view got shorter): bring the cursor line back into sight.
        if self.editing && new_h < self.view_h - 20.0 && ctx.memory(|m| m.has_focus(self.edit_id)) {
            self.scroll_to = Some(self.cursor);
            ctx.request_repaint();
        }
        self.view_h = new_h;
        self.content_h = area.content_size.y.max(1.0);
        if let Some((changed, range)) = out_info {
            if let Some(r) = range {
                let a = text::byte_at(&self.text, r.primary.index.0);
                let b = text::byte_at(&self.text, r.secondary.index.0);
                self.sel = (a.min(b), a.max(b));
                self.cursor = a;
            }
            if changed {
                let now = ui.input(|i| i.time);
                let before = std::mem::replace(&mut self.shadow, self.text.clone());
                let sel = self.sel;
                self.push_undo(before, sel, true, now);
                self.changed();
            }
        }
    }

    /// The bracket at (or just before) the cursor and its partner, outside strings and comments.
    fn brackets(&self) -> Option<(usize, usize)> {
        if !self.editing || self.painted.text != self.text || self.sel.0 != self.sel.1 {
            return None;
        }
        let s = &self.text;
        let at = self.cursor.min(s.len());
        let spans = &self.painted.spans;
        let skip = |i: usize| {
            let k = spans.partition_point(|(r, _)| r.end <= i);
            spans.get(k).is_some_and(|(r, t)| r.start <= i && matches!(t, Tok::Comment | Tok::String))
        };
        for pos in [Some(at), at.checked_sub(1)].into_iter().flatten() {
            if let Some(m) = text::matching_bracket(s, pos, skip) {
                return Some((pos.min(m), pos.max(m)));
            }
        }
        None
    }

    fn find_rows(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let now = Self::now(ui);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 110.0).max(120.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).hint_text("Find").desired_width(w));
            if self.focus_search {
                r.request_focus();
                self.focus_search = false;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.step_find(1);
            }
            let count = match (&self.find.error, self.find.hits.len(), self.find.query.is_empty()) {
                (Some(e), _, _) => e.clone(),
                (None, _, true) => String::new(),
                (None, 0, false) => "No matches".into(),
                (None, n, false) => format!("{} of {n}", (self.find.current + 1).min(n)),
            };
            ui.add(egui::Label::new(egui::RichText::new(count).small()).truncate());
        });
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 110.0).max(120.0);
            ui.add(egui::TextEdit::singleline(&mut self.find.with).hint_text(if self.find.regex { "Replace with ($1 = group)" } else { "Replace with" }).desired_width(w));
        });
        let _ = (accent, now);
    }

    fn tool_row(&mut self, ui: &mut egui::Ui, accent: Color32) -> Option<FileAction> {
        let mut action = None;
        let now = Self::now(ui);
        let out = egui::ScrollArea::horizontal().id_salt("code_tools").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                match self.tab {
                    Tab::Edit => {
                        if chrome::tool(ui, "undo", "Undo", false, accent).clicked() {
                            self.step_history(true);
                        }
                        if chrome::tool(ui, "redo", "Redo", false, accent).clicked() {
                            self.step_history(false);
                        }
                        chrome::divider(ui);
                        if chrome::tool(ui, "indentLeft", "Indent", false, accent).clicked() {
                            self.indent_op(false, now);
                        }
                        if chrome::tool(ui, "outdent", "Outdent", false, accent).clicked() {
                            self.indent_op(true, now);
                        }
                        if chrome::tool(ui, "comment", "Comment", false, accent).on_hover_text("Comment or uncomment the lines").clicked() {
                            self.comment_op(now);
                        }
                        let mut case = None;
                        chrome::tool_menu(ui, "case", "Case", accent, |ui| {
                            for (label, c) in [("UPPER CASE", Case::Upper), ("lower case", Case::Lower), ("Title Case", Case::Title)] {
                                if chrome::menu_item(ui, label) {
                                    case = Some(c);
                                    ui.close();
                                }
                            }
                        });
                        if let Some(c) = case {
                            self.case_op(c, now);
                        }
                        if chrome::tool(ui, "select", "Select all", false, accent).clicked() {
                            self.select_all();
                        }
                    }
                    Tab::Find => {
                        if chrome::tool(ui, "chevronUp", "Previous", false, accent).clicked() {
                            self.step_find(-1);
                        }
                        if chrome::tool(ui, "chevronDown", "Next", false, accent).clicked() {
                            self.step_find(1);
                        }
                        if chrome::tool(ui, "replace", "Replace", false, accent).clicked() {
                            self.replace_one(now);
                        }
                        if chrome::tool(ui, "replace", "Replace all", false, accent).clicked() {
                            self.replace_everything(now);
                        }
                        chrome::divider(ui);
                        if chrome::tool(ui, "case", "Match case", self.find.match_case, accent).clicked() {
                            self.find.match_case = !self.find.match_case;
                        }
                        if chrome::tool(ui, "markdownSource", "Regex", self.find.regex, accent).on_hover_text("Regular expressions").clicked() {
                            self.find.regex = !self.find.regex;
                        }
                    }
                    Tab::View => {
                        if chrome::tool(ui, "lineNumbers", "Go to line", self.goto_open, accent).clicked() {
                            self.goto_open = !self.goto_open;
                            self.focus_goto = self.goto_open;
                        }
                        if chrome::tool(ui, "breaks", "Wrap", self.prefs.wrap, accent).on_hover_text("Wrap long lines").clicked() {
                            self.prefs.wrap = !self.prefs.wrap;
                            self.save_prefs();
                        }
                        if chrome::tool(ui, "pilcrow", "Spaces", self.prefs.whitespace, accent).on_hover_text("Show spaces and tabs").clicked() {
                            self.prefs.whitespace = !self.prefs.whitespace;
                            self.save_prefs();
                        }
                        if chrome::tool(ui, "shrink", "Smaller", false, accent).clicked() {
                            self.prefs.size = (self.prefs.size - 1.0).max(9.0);
                            self.save_prefs();
                        }
                        if chrome::tool(ui, "grow", "Larger", false, accent).clicked() {
                            self.prefs.size = (self.prefs.size + 1.0).min(28.0);
                            self.save_prefs();
                        }
                        chrome::divider(ui);
                        let mut pick = None;
                        let current = self.lang.name;
                        chrome::tool_menu(ui, "markdownSource", "Language", accent, |ui| {
                            for l in syntax::LANGS {
                                let label = if l.name == current { format!("• {}", l.name) } else { l.name.to_owned() };
                                if chrome::menu_item(ui, &label) {
                                    pick = Some(l);
                                    ui.close();
                                }
                            }
                        });
                        if let Some(l) = pick {
                            self.set_lang(l);
                        }
                        let mut eol = None;
                        let cur_eol = self.eol;
                        chrome::tool_menu(ui, "lineSpacing", cur_eol.label(), accent, |ui| {
                            ui.label(egui::RichText::new("Line endings").weak());
                            for (e, label) in [(Eol::CrLf, "Windows (CRLF)"), (Eol::Lf, "Unix, macOS (LF)"), (Eol::Cr, "Old Mac (CR)")] {
                                let label = if e == cur_eol { format!("• {label}") } else { label.to_owned() };
                                if chrome::menu_item(ui, &label) {
                                    eol = Some(e);
                                    ui.close();
                                }
                            }
                        });
                        if let Some(e) = eol {
                            if e != self.eol {
                                self.eol = e;
                                self.mixed_eol = false;
                                self.changed();
                            }
                        }
                        let mut enc = None;
                        let cur_enc = self.encoding;
                        chrome::tool_menu(ui, "fonts", cur_enc.label(), accent, |ui| {
                            ui.label(egui::RichText::new("Save with encoding").weak());
                            for e in Encoding::ALL {
                                let label = if e == cur_enc { format!("• {}", e.label()) } else { e.label().to_owned() };
                                if chrome::menu_item(ui, &label) {
                                    enc = Some(e);
                                    ui.close();
                                }
                            }
                        });
                        if let Some(e) = enc {
                            if e != self.encoding {
                                self.encoding = e;
                                self.changed();
                            }
                        }
                        let mut ind = None;
                        let cur_ind = self.indent;
                        chrome::tool_menu(ui, "indentLeft", "Indent", accent, |ui| {
                            ui.label(egui::RichText::new("Indent with").weak());
                            for i in [Indent::Tab, Indent::Spaces(2), Indent::Spaces(4), Indent::Spaces(8)] {
                                let label = if i == cur_ind { format!("• {}", i.label()) } else { i.label() };
                                if chrome::menu_item(ui, &label) {
                                    ind = Some(i);
                                    ui.close();
                                }
                            }
                        });
                        if let Some(i) = ind {
                            self.indent = i;
                        }
                    }
                    Tab::File => {
                        if chrome::tool(ui, "saveAs", "Save as", false, accent).clicked() {
                            action = Some(FileAction::SaveAs(self.default_ext()));
                        }
                        if chrome::tool(ui, "share", "Share", false, accent).clicked() {
                            action = Some(FileAction::Share);
                        }
                        if chrome::tool(ui, "print", "Print", false, accent).clicked() {
                            action = Some(FileAction::Print);
                        }
                        if chrome::tool(ui, "export", "PDF", false, accent).on_hover_text("Export PDF").clicked() {
                            action = Some(FileAction::ExportPdf);
                        }
                        if chrome::tool(ui, "properties", "Info", false, accent).clicked() {
                            action = Some(FileAction::Info);
                        }
                    }
                }
            });
        });
        chrome::scroll_hints(ui, &out);
        action
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let (strip, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::hover());
        let w = strip.width() / TABS.len() as f32;
        for (i, (t, icon, label)) in TABS.into_iter().enumerate() {
            let r = egui::Rect::from_min_size(egui::pos2(strip.left() + i as f32 * w, strip.top()), egui::vec2(w, strip.height()));
            let resp = ui.interact(r, ui.scope_id().with(("code-tab", i)), egui::Sense::click());
            let selected = self.tab == t;
            let fg = if selected { accent } else { ui.visuals().text_color().gamma_multiply(0.7) };
            let p = ui.painter();
            chrome::icon(p, egui::Rect::from_center_size(egui::pos2(r.center().x, r.top() + 20.0), egui::Vec2::splat(chrome::ICON)), icon, fg, accent);
            p.text(egui::pos2(r.center().x, r.bottom() - 12.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.5), fg);
            if selected {
                let bar = egui::Rect::from_center_size(egui::pos2(r.center().x, r.bottom() - 2.0), egui::vec2(28.0, 3.0));
                p.rect_filled(bar, 1.5, accent);
            }
            if resp.clicked() {
                if t == Tab::Find && self.tab != Tab::Find {
                    self.focus_search = true;
                    // Start from the selected word.
                    if self.sel.1 > self.sel.0 && !self.text[self.sel.0..self.sel.1].contains('\n') {
                        self.find.query = self.text[self.sel.0..self.sel.1].to_owned();
                    }
                }
                self.tab = t;
            }
        }
    }
}

/// Text colors for both themes (on the app's own dark and light surfaces).
struct Palette {
    text: Color32,
    gutter_bg: Color32,
    gutter_fg: Color32,
    gutter_line: Color32,
    hit: Color32,
    hit_current: Color32,
    bracket: Color32,
    whitespace: Color32,
    dark: bool,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                text: Color32::from_rgb(0xD9, 0xDD, 0xE0),
                gutter_bg: Color32::from_rgb(0x24, 0x27, 0x2B),
                gutter_fg: Color32::from_rgb(0x6E, 0x76, 0x7E),
                gutter_line: Color32::from_rgb(0x3A, 0x3F, 0x45),
                hit: Color32::from_rgba_unmultiplied(0xE0, 0x9A, 0x10, 70),
                hit_current: Color32::from_rgba_unmultiplied(0xE0, 0x9A, 0x10, 170),
                bracket: Color32::from_rgba_unmultiplied(0x7F, 0xB0, 0xE8, 90),
                whitespace: Color32::from_rgb(0x55, 0x5C, 0x63),
                dark,
            }
        } else {
            Self {
                text: Color32::from_rgb(0x3D, 0x48, 0x52),
                gutter_bg: Color32::from_rgb(0xEC, 0xEE, 0xF0),
                gutter_fg: Color32::from_rgb(0x98, 0xA1, 0xAA),
                gutter_line: Color32::from_rgb(0xD5, 0xD9, 0xDD),
                hit: Color32::from_rgba_unmultiplied(0xF2, 0xB7, 0x2E, 90),
                hit_current: Color32::from_rgba_unmultiplied(0xF2, 0xA0, 0x10, 200),
                bracket: Color32::from_rgba_unmultiplied(0x2F, 0x6D, 0xB5, 60),
                whitespace: Color32::from_rgb(0xB8, 0xBF, 0xC6),
                dark,
            }
        }
    }

    fn tok(&self, t: Option<Tok>) -> Color32 {
        let Some(t) = t else { return self.text };
        let rgb = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        if self.dark {
            rgb(match t {
                Tok::Comment => 0x7A9A6C,
                Tok::String => 0xD69D7A,
                Tok::Number => 0xB5CEA8,
                Tok::Keyword => 0x6CA4E0,
                Tok::Type => 0x5FC4B0,
                Tok::Function => 0xDCD28E,
                Tok::Variable => 0x9CD3F5,
                Tok::Tag => 0x6CA4E0,
                Tok::Attr => 0x9CD3F5,
                Tok::Key => 0x9CD3F5,
                Tok::Section => 0xC9A0DC,
                Tok::Heading => 0x6CA4E0,
            })
        } else {
            rgb(match t {
                Tok::Comment => 0x4E8A3E,
                Tok::String => 0xA8442A,
                Tok::Number => 0x16825D,
                Tok::Keyword => 0x2F5FB5,
                Tok::Type => 0x23808F,
                Tok::Function => 0x7A5C12,
                Tok::Variable => 0x1F4F8A,
                Tok::Tag => 0x2F5FB5,
                Tok::Attr => 0xB0402A,
                Tok::Key => 0x1F4F8A,
                Tok::Section => 0x8A3FA8,
                Tok::Heading => 0x2F5FB5,
            })
        }
    }
}

/// The colored text: syntax colors, find matches (current one stronger), the matched bracket
/// pair, and (optionally) · for spaces and → for tabs — same number of characters, so the editor's
/// cursor positions still line up.
#[allow(clippy::too_many_arguments)]
fn build_job(s: &str, spans: &[(Range<usize>, Tok)], hits: &[(usize, usize)], current: Option<usize>, brackets: Option<(usize, usize)>, pal: &Palette, font: &egui::FontId, show_ws: bool) -> LayoutJob {
    let ok = |a: usize, b: usize| a < b && b <= s.len() && s.is_char_boundary(a) && s.is_char_boundary(b);
    let mut cuts: Vec<usize> = Vec::with_capacity(spans.len() * 2 + hits.len() * 2 + 6);
    cuts.push(0);
    cuts.push(s.len());
    for (r, _) in spans {
        if ok(r.start, r.end) {
            cuts.push(r.start);
            cuts.push(r.end);
        }
    }
    for &(a, b) in hits {
        if ok(a, b) {
            cuts.push(a);
            cuts.push(b);
        }
    }
    let br: Vec<usize> = brackets.map(|(a, b)| vec![a, b]).unwrap_or_default().into_iter().filter(|&p| ok(p, p + 1)).collect();
    for &p in &br {
        cuts.push(p);
        cuts.push(p + 1);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    let (mut sp, mut hp) = (0, 0);
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b {
            continue;
        }
        while sp < spans.len() && spans[sp].0.end <= a {
            sp += 1;
        }
        while hp < hits.len() && hits[hp].1 <= a {
            hp += 1;
        }
        let tok = spans.get(sp).filter(|(r, _)| r.start <= a).map(|(_, t)| *t);
        let bg = if br.contains(&a) {
            pal.bracket
        } else if hits.get(hp).is_some_and(|h| h.0 <= a) {
            if current == Some(hp) { pal.hit_current } else { pal.hit }
        } else {
            Color32::TRANSPARENT
        };
        let fmt = TextFormat { font_id: font.clone(), color: pal.tok(tok), background: bg, ..Default::default() };
        let piece = &s[a..b];
        if show_ws && piece.contains([' ', '\t']) {
            // Whitespace marks in their own faint color.
            let mut run = String::new();
            let mut run_ws = None;
            for c in piece.chars() {
                let is_ws = c == ' ' || c == '\t';
                if run_ws.is_some_and(|w| w != is_ws) {
                    let f = if run_ws == Some(true) { TextFormat { color: pal.whitespace, ..fmt.clone() } } else { fmt.clone() };
                    job.append(&run, 0.0, f);
                    run.clear();
                }
                run_ws = Some(is_ws);
                run.push(match c {
                    ' ' => '·',
                    '\t' => '→',
                    c => c,
                });
            }
            if !run.is_empty() {
                let f = if run_ws == Some(true) { TextFormat { color: pal.whitespace, ..fmt.clone() } } else { fmt };
                job.append(&run, 0.0, f);
            }
        } else {
            job.append(piece, 0.0, fmt);
        }
    }
    if s.is_empty() {
        job.append("", 0.0, TextFormat { font_id: font.clone(), color: pal.text, ..Default::default() });
    }
    job
}

impl DocScreen for CodeScreen {
    fn name(&self) -> &str {
        &self.name
    }
    fn tool(&self) -> Tool {
        Tool::Word
    }
    fn dirty(&self) -> bool {
        self.dirty
    }
    fn editing(&self) -> bool {
        self.editing
    }
    fn set_editing(&mut self, on: bool) {
        self.editing = on;
        if on {
            self.search_open = false;
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) {
        self.load_prefs(&cx.scratch);
        let bg = if cx.dark { Color32::from_rgb(0x1E, 0x21, 0x24) } else { Color32::from_rgb(0xFA, 0xFB, 0xFC) };
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(rect, 0.0, bg);
        // Viewer mode: leave room under the floating bars at the top.
        if !self.editing {
            ui.add_space(cx.top_inset);
        }
        self.editor(ui, cx.dark);
    }

    fn take_tapped(&mut self) -> bool {
        std::mem::take(&mut self.tapped)
    }
    fn scrolled(&self) -> bool {
        self.scrolled
    }
    fn position(&self) -> (usize, usize) {
        let pages = (self.content_h / self.view_h).ceil().max(1.0) as usize;
        let page = ((self.offset.y + self.view_h * 0.5) / self.view_h).floor() as usize;
        (page.min(pages - 1), pages)
    }

    fn search_open(&self) -> bool {
        self.search_open
    }
    fn toggle_search(&mut self) {
        self.search_open = !self.search_open;
        self.focus_search = self.search_open;
    }
    fn search_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(44.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).hint_text("Find in file").desired_width((ui.available_width() - 200.0).max(100.0)));
            if self.focus_search {
                r.request_focus();
                self.focus_search = false;
            }
            self.refresh_find();
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.step_find(1);
                r.request_focus();
            }
            let big = |t: &str| egui::Button::new(t).min_size(egui::vec2(48.0, 36.0));
            if ui.add(big("Prev")).clicked() {
                self.step_find(-1);
            }
            if ui.add(big("Next")).clicked() {
                self.step_find(1);
            }
            let n = self.find.hits.len();
            ui.label(match (n, self.find.query.is_empty()) {
                (_, true) => String::new(),
                (0, false) => "No matches".into(),
                (n, false) => format!("{} of {n}", (self.find.current + 1).min(n)),
            });
        });
    }

    fn view_menu(&self) -> Vec<(String, &'static str)> {
        let tick = |on: bool, t: &str| format!("{t}: {}", if on { "on" } else { "off" });
        vec![
            (tick(self.prefs.wrap, "Wrap long lines"), "wrap"),
            (tick(self.prefs.whitespace, "Show spaces and tabs"), "ws"),
            ("Larger text".to_owned(), "bigger"),
            ("Smaller text".to_owned(), "smaller"),
        ]
    }
    fn view_action(&mut self, id: &str) {
        match id {
            "wrap" => self.prefs.wrap = !self.prefs.wrap,
            "ws" => self.prefs.whitespace = !self.prefs.whitespace,
            "bigger" => self.prefs.size = (self.prefs.size + 1.0).min(28.0),
            "smaller" => self.prefs.size = (self.prefs.size - 1.0).max(9.0),
            _ => return,
        }
        self.save_prefs();
    }

    fn can_clip(&self) -> Option<crate::clip::Can> {
        Some(crate::clip::Can::editor(self.sel.1 > self.sel.0))
    }
    fn clip(&mut self, ctx: &egui::Context, op: crate::clip::Op) {
        // (Only asked when the editor isn't focused.) The text box does the work: focus it with
        // the selection it had.
        self.pending_sel = Some(self.sel);
        ctx.memory_mut(|m| m.request_focus(self.edit_id));
        crate::clip::send(ctx, op);
    }
    fn undo(&mut self) {
        self.step_history(true);
    }
    fn redo(&mut self) {
        self.step_history(false);
    }

    fn edit_bar(&mut self, ui: &mut egui::Ui, cx: &ScreenCtx) -> Option<FileAction> {
        let accent = cx.accent;
        let mut action = None;
        if let Some(s) = self.status.take() {
            action = Some(FileAction::Status(s));
        }
        // Status line, like Notepad++'s bottom bar.
        ui.add(egui::Label::new(egui::RichText::new(self.status_line()).small().weak()).truncate());
        match self.tab {
            Tab::Find => self.find_rows(ui, accent),
            Tab::View if self.goto_open => {
                ui.horizontal(|ui| {
                    ui.label("Line");
                    let r = ui.add(egui::TextEdit::singleline(&mut self.goto).hint_text(format!("1 – {}", self.painted.lines.max(1))).desired_width(100.0));
                    if self.focus_goto {
                        r.request_focus();
                        self.focus_goto = false;
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.add(egui::Button::new("Go").min_size(egui::vec2(56.0, 36.0))).clicked() || enter {
                        self.go_to_line();
                    }
                });
            }
            _ => {}
        }
        if let Some(a) = self.tool_row(ui, accent) {
            action = Some(a);
        }
        if let Some(s) = self.status.take() {
            action = Some(FileAction::Status(s));
        }
        self.tab_strip(ui, accent);
        action
    }

    fn can_save_in_place(&self) -> bool {
        true
    }

    fn default_ext(&self) -> &'static str {
        let ext = self.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        syntax::LANGS.iter().flat_map(|l| l.exts.iter()).find(|e| **e == ext).copied().unwrap_or("txt")
    }

    fn write_to(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let (bytes, missing) = self.current_bytes();
        std::fs::write(path, &bytes).map_err(|e| e.to_string())?;
        let mut lost = Vec::new();
        if missing > 0 {
            lost.push(format!("{missing} character(s) {} can't hold", self.encoding.label()));
        }
        if self.dirty && self.lossy && (self.encoding, self.eol) == self.saved_format {
            lost.push(format!("bytes that aren't valid {}", self.encoding.label()));
        }
        Ok(lost)
    }

    fn mark_saved(&mut self, name: &str, path: &Path) {
        if let Ok(b) = std::fs::read(path) {
            self.original = b;
        }
        self.name = name.to_owned();
        self.saved_text = self.text.clone();
        self.saved_format = (self.encoding, self.eol);
        self.lossy = false;
        self.mixed_eol = false;
        self.changed();
    }

    fn export_pdf(&mut self, path: &Path) -> Result<(), String> {
        // Word Slate lays the text out as a plain-text document.
        let mut v = crate::word_viewer::WordViewer::open_bytes("code.txt", self.text.as_bytes())?;
        v.export_pdf(path)
    }

    fn info_line(&mut self) -> String {
        format!("{} lines · {} · {} · {} · {}", self.painted.lines.max(1), self.lang.name, self.indent.label(), self.eol.label(), self.encoding.label())
    }

    fn take_open_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    fn plain_keyboard(&self) -> bool {
        self.editing
    }

    fn as_code(&mut self) -> Option<&mut CodeScreen> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_files_open_in_code_mode_documents_do_not() {
        for n in ["a.json", "run.bat", "x.cmd", "s.ps1", "m.py", "app.js", "t.ts", "c.cpp", "k.kt", "r.rs", "s.sh", "c.yml", "p.toml", "q.sql", "s.css", "d.xml", "Main.java", "P.cs"] {
            assert!(opens_as_code(n), "{n}");
        }
        for n in ["notes.txt", "readme.md", "page.html", "letter.docx", "log.log"] {
            assert!(!opens_as_code(n), "{n}");
        }
    }

    /// Open → save without changes → byte-identical; edit and undo → byte-identical; a real edit
    /// keeps the encoding and line endings.
    #[test]
    fn saving_is_byte_exact() {
        let dir = std::env::temp_dir().join("ds-code-test");
        let _ = std::fs::create_dir_all(&dir);
        let samples: Vec<(&str, Vec<u8>)> = vec![
            ("a.json", b"{\n  \"a\": [1, 2]\n}\n".to_vec()),
            ("b.bat", b"@echo off\r\nREM hi\r\nset X=%1\r\n".to_vec()),
            ("c.py", "\u{FEFF}def f():\r\n\treturn 'é'\r\n".as_bytes().to_vec()),
            ("d.ps1", [&[0xFF, 0xFE][..], &"Write-Host 'x'\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()].concat()),
            ("e.sh", b"echo caf\xe9 \x80\n".to_vec()),
            ("f.txt", b"mixed\r\nendings\nhere\r\n".to_vec()),
            ("g.ini", b"no final newline".to_vec()),
        ];
        for (name, bytes) in samples {
            let mut c = CodeScreen::open(name, &bytes);
            let p = dir.join(name);
            c.write_to(&p).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), bytes, "{name}: unchanged save");
            // Edit, then undo: the same bytes again.
            let t = format!("{}x", c.text);
            c.apply(t, (0, 0), 10.0);
            assert!(c.dirty);
            c.step_history(true);
            assert!(!c.dirty, "{name}: undo back to saved");
            c.write_to(&p).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), bytes, "{name}: edit + undo");
            // A real edit keeps the format.
            let t = format!("{}y", c.text);
            c.apply(t, (0, 0), 20.0);
            c.write_to(&p).unwrap();
            let d = text::decode(&std::fs::read(&p).unwrap());
            assert_eq!((d.encoding, d.eol), (c.encoding, c.eol), "{name}: format kept");
            assert!(d.text.ends_with('y'));
        }
    }

    #[test]
    fn undo_redo_and_find_replace() {
        let mut c = CodeScreen::open("a.py", b"x = 1\ny = 2\nx = 3\n");
        c.find.query = "x".into();
        c.find.match_case = true;
        c.refresh_find();
        assert_eq!(c.find.hits.len(), 2);
        c.find.with = "z".into();
        c.replace_everything(1.0);
        assert_eq!(c.text, "z = 1\ny = 2\nz = 3\n");
        c.step_history(true);
        assert_eq!(c.text, "x = 1\ny = 2\nx = 3\n");
        c.step_history(false);
        assert_eq!(c.text, "z = 1\ny = 2\nz = 3\n");
        c.sel = (0, c.text.len());
        c.comment_op(2.0);
        assert!(c.text.starts_with("# z = 1\n# y = 2"));
    }

    /// A long press (also the first one, before the keyboard is up) selects the word under the
    /// finger, a handle stretches the selection, and cut and paste go through the clipboard.
    #[test]
    fn long_press_handles_and_clipboard() {
        use crate::clip::Op;
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let cx = ScreenCtx { accent: Color32::RED, dark: true, scratch: std::env::temp_dir().join("ds-code-clip-test"), top_inset: 0.0, bottom_inset: 0.0 };
        let mut c = CodeScreen::open("a.py", b"first_word = 12345\nsecond = 2\n");
        c.set_editing(true);
        let mut t = 0.0;
        let mut frame = |c: &mut CodeScreen, events: Vec<egui::Event>, dt: f64| {
            t += dt;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(393.0, 851.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            crate::clip::feed(&mut raw);
            let mut out = ctx.run_ui(raw, |ui| {
                crate::clip::begin(ui.ctx());
                egui::CentralPanel::default().show(ui, |ui| c.editor(ui, cx.dark));
                crate::clip::text_boxes(ui.ctx(), ui.ctx().content_rect());
                crate::clip::end(ui.ctx());
            });
            out.textures_delta.clear();
        };
        let touch = |p: egui::Pos2, down: bool| {
            let phase = if down { egui::TouchPhase::Start } else { egui::TouchPhase::End };
            vec![
                egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: p, force: None },
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() },
            ]
        };
        for _ in 0..3 {
            frame(&mut c, vec![], 0.03);
        }
        // The first line, a bit right of the line numbers; before and after the box has focus.
        let p = egui::pos2(75.0, 22.0);
        for round in 0..2 {
            frame(&mut c, touch(p, true), 0.03);
            for _ in 0..40 {
                frame(&mut c, vec![], 0.03);
            }
            frame(&mut c, touch(p, false), 0.03);
            frame(&mut c, vec![], 1.0);
            assert_eq!(&c.text[c.sel.0..c.sel.1], "first_word", "round {round}");
        }
        assert!(c.can_clip().unwrap().copy);
        // Drag the right handle far to the right: to the end of the line.
        let font = egui::FontId::monospace(c.prefs.size);
        let (w, h) = ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
        let gutter = (2.0 * w + 14.0).ceil();
        let knob = egui::pos2(8.0 + gutter + 6.0 + 10.0 * w, 8.0 + 6.0 + h + 11.0);
        frame(&mut c, touch(knob, true), 0.03);
        for i in 1..=8 {
            frame(&mut c, vec![egui::Event::PointerMoved(knob + egui::vec2(20.0 * i as f32, 0.0))], 0.03);
        }
        frame(&mut c, touch(knob + egui::vec2(160.0, 0.0), false), 0.03);
        frame(&mut c, vec![], 1.0);
        assert_eq!(&c.text[c.sel.0..c.sel.1], "first_word = 12345");
        c.clip(&ctx, Op::Cut);
        frame(&mut c, vec![], 0.03);
        frame(&mut c, vec![], 0.03);
        assert_eq!(c.text, "\nsecond = 2\n");
        assert_eq!(crate::clip::get().unwrap().text, "first_word = 12345");
        c.clip(&ctx, Op::Paste);
        frame(&mut c, vec![], 0.03);
        frame(&mut c, vec![], 0.03);
        assert_eq!(c.text, "first_word = 12345\nsecond = 2\n");
        // A finger well below the last line: the pop-up goes by the word, never over it (on the
        // first press, before the box has the focus, and on the next one).
        ctx.memory_mut(|m| m.surrender_focus(c.edit_id));
        let mut c = CodeScreen::open("b.py", b"a = 1\nbb = 2");
        c.set_editing(true);
        for _ in 0..3 {
            frame(&mut c, vec![], 0.03);
        }
        let word = egui::Rect::from_min_size(egui::pos2(8.0 + gutter + 6.0, 8.0 + 6.0 + h), egui::vec2(6.0 * w, h));
        for round in 0..2 {
            let p = egui::pos2(75.0, 90.0);
            frame(&mut c, touch(p, true), 0.03);
            for _ in 0..40 {
                frame(&mut c, vec![], 0.03);
            }
            frame(&mut c, touch(p, false), 0.03);
            frame(&mut c, vec![], 1.0);
            assert!(c.sel.1 > c.sel.0, "round {round}");
            let bar = crate::clip::shown_bar().unwrap();
            assert!(!bar.intersects(word), "round {round}: {bar:?} over {word:?}");
        }
    }
}
