//! Cut, copy, paste and select all: one set of rules for every app.
//!
//! - The system clipboard. egui has none on Android (its Copy only fills a string inside the
//!   app), so text goes through MainActivity: [`put`] and [`get`]. Formatting travels as HTML
//!   next to the plain text, so a paste into another app or another document keeps it.
//! - The strip under the edit bar ([`strip`]): Cut · Copy · Paste · Select all, always in sight.
//! - The pop-up over a selection after a long press or double tap ([`bar`]), as Android shows it.
//! - Text boxes (search, formula bar, cards…): [`text_boxes`] gives them the same pop-up, and
//!   [`send`] turns a tap on either one into the events egui's text boxes understand.

use std::cell::RefCell;

use eframe::egui::{self, Color32, Id, Rect};

/// What a tap on the strip or the pop-up asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl Op {
    const ALL: [Op; 4] = [Op::Cut, Op::Copy, Op::Paste, Op::SelectAll];

    fn label(self) -> &'static str {
        match self {
            Op::Cut => "Cut",
            Op::Copy => "Copy",
            Op::Paste => "Paste",
            Op::SelectAll => "Select all",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Op::Cut => "cut",
            Op::Copy => "copy",
            Op::Paste => "paste",
            Op::SelectAll => "select",
        }
    }
}

/// Which of them make sense right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Can {
    pub cut: bool,
    pub copy: bool,
    pub paste: bool,
    pub all: bool,
}

impl Can {
    /// In an editor: Paste and Select all always work, Cut and Copy need a selection.
    pub fn editor(selected: bool) -> Self {
        Self { cut: selected, copy: selected, paste: true, all: true }
    }
    /// In a viewer: nothing that changes the document.
    pub fn viewer(selected: bool) -> Self {
        Self { cut: false, copy: selected, paste: false, all: true }
    }
    fn has(self, op: Op) -> bool {
        match op {
            Op::Cut => self.cut,
            Op::Copy => self.copy,
            Op::Paste => self.paste,
            Op::SelectAll => self.all,
        }
    }
    fn any(self) -> bool {
        Op::ALL.into_iter().any(|o| self.has(o))
    }
}

// ---------------------------------------------------------------------------- system clipboard

/// What the clipboard holds: plain text, and the same with formatting when the source had any.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Clip {
    pub text: String,
    pub html: Option<String>,
}

/// A copy too big for Android's clipboard: kept here, valid while the system's own content stays
/// what it was at that moment.
struct Kept {
    clip: Clip,
    system: Option<Clip>,
}

/// The pop-up over a text box: the box it belongs to, and where the finger was.
#[derive(Clone, Copy)]
struct BoxBar {
    id: Id,
    at: Rect,
}

#[derive(Default)]
struct State {
    kept: Option<Kept>,
    /// Stands in for the system clipboard where there's no Android (desktop, tests).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    local: Option<Clip>,
    /// Events for the next frame (see [`send`]).
    queue: Vec<egui::Event>,
    /// Where the strip and the pop-ups were drawn last frame, and where they are this frame.
    last_rects: Vec<Rect>,
    rects: Vec<Rect>,
    /// The text box whose focus is being held while a finger is on one of those.
    held: Option<Id>,
    box_bar: Option<BoxBar>,
    /// The screen placed the pop-up itself in this frame (the code editor).
    placed_bar: bool,
    /// A long press in a text box that wasn't focused yet, and where.
    long_press: Option<(Id, egui::Pos2)>,
    seeded: bool,
    /// The bottom edge of the strip this frame (0 when there's none).
    strip_bottom: f32,
    /// Text was tapped this frame: the keyboard should be up.
    text_tapped: bool,
}

// The user interface runs on one thread, so this needs no lock.
thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

enum Stored {
    /// On the system clipboard. `shown`: Android showed its own "copied" note (Android 13+).
    Yes { shown: bool },
    TooBig,
}

#[cfg(target_os = "android")]
fn system_put(clip: &Clip) -> Stored {
    let Some(app) = crate::android_bridge::app() else { return Stored::TooBig };
    match crate::android_bridge::clip_put(app, &clip.text, clip.html.as_deref()) {
        Ok(0) => Stored::TooBig,
        Ok(n) => Stored::Yes { shown: n == 2 },
        Err(e) => {
            log::warn!("clipboard: {e}");
            Stored::TooBig
        }
    }
}

#[cfg(target_os = "android")]
fn system_get() -> Option<Clip> {
    let app = crate::android_bridge::app()?;
    let (text, html) = crate::android_bridge::clip_get(app).inspect_err(|e| log::warn!("clipboard: {e}")).ok()??;
    Some(Clip { text, html })
}

#[cfg(not(target_os = "android"))]
fn system_put(clip: &Clip) -> Stored {
    with(|s| s.local = Some(clip.clone()));
    Stored::Yes { shown: false }
}

#[cfg(not(target_os = "android"))]
fn system_get() -> Option<Clip> {
    with(|s| s.local.clone())
}

/// Put a copy on the clipboard and say so (`cut`: "Cut" instead of "Copied").
pub fn put(text: String, html: Option<String>, cut: bool) {
    let clip = Clip { text, html: html.filter(|h| !h.is_empty()) };
    match system_put(&clip) {
        Stored::Yes { shown } => {
            with(|s| s.kept = None);
            if !shown {
                crate::links::note(if cut { "Cut" } else { "Copied" });
            }
        }
        Stored::TooBig => {
            let system = system_get();
            with(|s| s.kept = Some(Kept { clip, system }));
            crate::links::note("Copied. It's too big for Android's clipboard, so you can only paste it in Document Slate");
        }
    }
}

/// What the clipboard holds, if it's text.
pub fn get() -> Option<Clip> {
    let system = system_get();
    let kept = with(|s| s.kept.as_ref().filter(|k| k.system == system).map(|k| k.clip.clone()));
    kept.or(system)
}

/// The clipboard for a paste; says so when there's nothing to paste.
pub fn get_or_note() -> Option<Clip> {
    let c = get().filter(|c| !c.text.is_empty());
    if c.is_none() {
        crate::links::note("Nothing to paste");
    }
    c
}

// ---------------------------------------------------------------------------- once a frame

/// Marks egui's own (in-app) clipboard as "not empty" on Android: it drops Ctrl+V of a physical
/// keyboard when that is empty, and [`feed`] puts the real text in.
const SEED: &str = "\u{2060}";

/// Before egui reads this frame's input: the events queued by [`send`], and the system
/// clipboard's text for a Ctrl+V.
pub fn feed(raw: &mut egui::RawInput) {
    #[cfg(target_os = "android")]
    for e in &mut raw.events {
        if let egui::Event::Paste(t) = e {
            *t = get().map(|c| c.text).unwrap_or_default();
        }
    }
    raw.events.extend(with(|s| std::mem::take(&mut s.queue)));
}

/// Start of a frame. A press on the strip or a pop-up mustn't take the focus from the text box
/// it is for (that would close the keyboard, and Grid would leave the cell).
pub fn begin(ctx: &egui::Context) {
    let rects = with(|s| {
        s.last_rects = std::mem::take(&mut s.rects);
        s.strip_bottom = 0.0;
        s.last_rects.clone()
    });
    let (pressed, down, released, at) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_down(), i.pointer.any_released(), i.pointer.interact_pos()));
    if pressed {
        let on_bar = at.is_some_and(|p| rects.iter().any(|r| r.contains(p)));
        if let Some(id) = ctx.memory(|m| m.focused()).filter(|_| on_bar) {
            ctx.memory_mut(|m| m.set_focus_surrender(id, egui::SurrenderFocusOn::Never));
            with(|s| s.held = Some(id));
        }
    } else if !down && !released {
        // The finger is up again: back to normal (asking for the focus anew resets the rule).
        if let Some(id) = with(|s| s.held.take()) {
            ctx.memory_mut(|m| {
                if m.has_focus(id) {
                    m.request_focus(id);
                }
            });
        }
    }
}

/// End of a frame: text that egui's own text boxes copied goes to the system clipboard.
pub fn end(ctx: &egui::Context) {
    let copied: Vec<String> = ctx.output(|o| {
        o.commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(t) if t != SEED => Some(t.clone()),
                _ => None,
            })
            .collect()
    });
    for t in copied {
        put(t, None, false);
    }
    if cfg!(target_os = "android") && !with(|s| std::mem::replace(&mut s.seeded, true)) {
        ctx.copy_text(SEED.to_owned());
    }
}

// ---------------------------------------------------------------------------- strip and pop-up

/// Height of the strip under the edit bar.
pub const STRIP_H: f32 = 42.0;

/// One button of the strip: icon and label side by side.
fn strip_button(ui: &mut egui::Ui, op: Op, on: bool, w: f32, fg: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, STRIP_H), if on { egui::Sense::click() } else { egui::Sense::hover() });
    let fg = if on { fg } else { fg.gamma_multiply(0.45) };
    let p = ui.painter();
    if resp.is_pointer_button_down_on() {
        p.rect_filled(r.shrink(3.0), 10.0, Color32::from_white_alpha(60));
    }
    let galley = p.layout_no_wrap(op.label().to_owned(), crate::theme::semibold(13.5), fg);
    let icon = 21.0;
    let x = r.center().x - (icon + 5.0 + galley.size().x) / 2.0;
    crate::icons::paint(p, Rect::from_center_size(egui::pos2(x + icon / 2.0, r.center().y), egui::Vec2::splat(icon)), op.icon(), fg, fg);
    p.galley(egui::pos2(x + icon + 5.0, r.center().y - galley.size().y / 2.0), galley, fg);
    resp
}

/// Cut · Copy · Paste · Select all across the edit bar. What can't be done now is dimmed.
pub fn strip(ui: &mut egui::Ui, can: Can, fg: Color32) -> Option<Op> {
    let mut picked = None;
    let out = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        // "Select all" needs more room than the others.
        let unit = ui.available_width().min(560.0) / 4.4;
        for op in Op::ALL {
            let w = if op == Op::SelectAll { unit * 1.4 } else { unit };
            if strip_button(ui, op, can.has(op), w, fg).clicked() {
                picked = Some(op);
            }
        }
    });
    with(|s| {
        s.rects.push(out.response.rect);
        s.strip_bottom = out.response.rect.bottom();
    });
    picked
}

const BAR_H: f32 = 44.0;

/// The touch area of a selection handle: `size` wide and high around its knob, but never past the
/// halfway line to the other handle's (a short word has them side by side).
pub fn handle_hit(knob: egui::Pos2, other: Option<egui::Pos2>, size: f32) -> Rect {
    let mut r = Rect::from_center_size(knob, egui::Vec2::splat(size));
    if let Some(o) = other {
        let (d, mid) = (o - knob, knob + (o - knob) / 2.0);
        if d.x.abs() >= d.y.abs() {
            if d.x > 0.0 { r.max.x = r.max.x.min(mid.x) } else if d.x < 0.0 { r.min.x = r.min.x.max(mid.x) }
        } else if d.y > 0.0 {
            r.max.y = r.max.y.min(mid.y);
        } else {
            r.min.y = r.min.y.max(mid.y);
        }
    }
    r
}

/// Text was tapped, so the keyboard should be up. Android hides it when the app goes to the
/// background, and egui then still believes it's there and never asks again.
pub fn text_tapped() {
    with(|s| s.text_tapped = true);
}

/// Was text tapped since the last call? (Text boxes are looked at here.)
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn take_text_tapped(ctx: &egui::Context) -> bool {
    let in_box = focused_box(ctx).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.clicked());
    with(|s| std::mem::take(&mut s.text_tapped)) || in_box
}

/// Where a dragged selection handle points. It starts exactly at `target` (the spot the handle
/// marks) wherever the finger landed on the knob, then moves with the finger: small text doesn't
/// jump a line at the first touch.
pub fn handle_aim(resp: &egui::Response, target: egui::Pos2) -> Option<egui::Pos2> {
    if !(resp.drag_started() || resp.dragged() || resp.drag_stopped()) {
        return None;
    }
    let p = resp.interact_pointer_pos()?;
    let id = resp.id.with("aim");
    if resp.drag_started() {
        resp.ctx.data_mut(|d| d.insert_temp(id, target - p));
    }
    Some(p + resp.ctx.data(|d| d.get_temp::<egui::Vec2>(id)).unwrap_or_default())
}

/// The pop-up menu of a selection: above `around`, or below it (and its handles) when there's no
/// room, always inside `within`. Only what can be done now is offered.
pub fn bar(ctx: &egui::Context, id: &str, around: Rect, within: Rect, can: Can) -> Option<Op> {
    if !can.any() || !within.is_positive() {
        return None;
    }
    let font = crate::theme::semibold(14.5);
    let style = ctx.global_style();
    let (fill, fg) = (style.visuals.window_fill, style.visuals.text_color());
    let items: Vec<(Op, std::sync::Arc<egui::Galley>)> =
        Op::ALL.into_iter().filter(|o| can.has(*o)).map(|o| (o, ctx.fonts_mut(|f| f.layout_no_wrap(o.label().to_owned(), font.clone(), fg)))).collect();
    let size = egui::vec2(items.iter().map(|(_, g)| g.size().x + 26.0).sum::<f32>() + 8.0, BAR_H);
    let shown = around.intersect(within);
    let shown = if shown.is_positive() { shown } else { Rect::from_center_size(within.clamp(around.center()), egui::Vec2::ZERO) };
    let above = shown.top() - BAR_H - 10.0;
    let below = shown.bottom() + 34.0;
    let y = if above >= within.top() + 2.0 {
        above
    } else if below + BAR_H <= within.bottom() - 2.0 {
        below
    } else {
        within.center().y - BAR_H / 2.0
    };
    let x = (shown.center().x - size.x / 2.0).min(within.right() - size.x - 6.0).max(within.left() + 6.0);
    let rect = Rect::from_min_size(egui::pos2(x, y), size);
    let mut picked = None;
    egui::Area::new(Id::unique("clip-bar").with(id)).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(size, egui::Sense::click());
        let shadow = egui::Shadow { offset: [0, 3], blur: 12, spread: 0, color: Color32::from_black_alpha(110) };
        ui.painter().add(shadow.as_shape(r, 12.0));
        ui.painter().rect(r, 12.0, fill, egui::Stroke::new(1.0, fg.gamma_multiply(0.2)), egui::StrokeKind::Inside);
        let mut x = r.left() + 4.0;
        for (op, galley) in items {
            let b = Rect::from_min_size(egui::pos2(x, r.top()), egui::vec2(galley.size().x + 26.0, BAR_H));
            let resp = ui.interact(b, ui.scope_id().with(op.label()), egui::Sense::click());
            if resp.is_pointer_button_down_on() {
                ui.painter().rect_filled(b.shrink(4.0), 8.0, fg.gamma_multiply(0.14));
            }
            ui.painter().galley(b.center() - galley.size() / 2.0, galley, fg);
            if resp.clicked() {
                picked = Some(op);
            }
            x = b.right();
        }
    });
    with(|s| s.rects.push(rect));
    picked
}

// ---------------------------------------------------------------------------- text boxes

/// The text box being typed in, if there is one.
pub fn focused_box(ctx: &egui::Context) -> Option<Id> {
    ctx.memory(|m| m.focused()).filter(|id| egui::TextEdit::load_state(ctx, *id).is_some())
}

fn box_selected(ctx: &egui::Context, id: Id) -> bool {
    egui::TextEdit::load_state(ctx, id).and_then(|s| s.cursor.char_range()).is_some_and(|r| !r.is_empty())
}

/// What can be done in the focused text box.
pub fn box_can(ctx: &egui::Context, id: Id) -> Can {
    Can::editor(box_selected(ctx, id))
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

/// Do `op` in the focused text box, on the next frame.
pub fn send(ctx: &egui::Context, op: Op) {
    let e = match op {
        Op::Cut => egui::Event::Cut,
        Op::Copy => egui::Event::Copy,
        Op::Paste => match get_or_note() {
            Some(c) => egui::Event::Paste(c.text),
            None => return,
        },
        Op::SelectAll => key(egui::Key::A, egui::Modifiers::COMMAND),
    };
    with(|s| s.queue.push(e));
    ctx.request_repaint();
}

/// Select the word at the caret of the focused text box. The step right first keeps it in this
/// word when the finger was on the first letter (word-left would go to the word before). It has
/// Shift because egui may take a bare arrow key for moving the focus to another control.
fn send_select_word(ctx: &egui::Context) {
    use egui::{Key, Modifiers};
    // Jumping by words is Ctrl, but Alt on a Mac.
    let word = if ctx.os().is_mac() { Modifiers::ALT } else { Modifiers::CTRL };
    with(|s| s.queue.extend([key(Key::ArrowRight, Modifiers::SHIFT), key(Key::ArrowLeft, word), key(Key::ArrowRight, word | Modifiers::SHIFT)]));
    ctx.request_repaint();
}

/// Open the pop-up for text box `id` (the code editor handles its own touches and calls this).
pub fn open_box_bar(id: Id, at: egui::Pos2) {
    set_box_bar(id, at);
    with(|s| s.placed_bar = true);
}

fn set_box_bar(id: Id, at: egui::Pos2) {
    with(|s| s.box_bar = Some(BoxBar { id, at: Rect::from_center_size(at, egui::vec2(2.0, 28.0)) }));
}

/// Where the pop-up of the last frame was.
#[cfg(test)]
pub fn shown_bar() -> Option<Rect> {
    with(|s| s.last_rects.first().copied().or(s.rects.first().copied()))
}

/// The pop-up for egui's text boxes, in every screen and card: a long press selects the word and
/// opens it, a double tap or a dragged selection opens it too. Call once a frame, after
/// everything else is drawn.
pub fn text_boxes(ctx: &egui::Context, within: Rect) {
    // egui only places the caret on a press in a box that already has the focus. So a long press
    // in another one focuses it first and presses again; the word is selected a frame later.
    if let Some((id, at)) = with(|s| s.long_press.take())
        && focused_box(ctx) == Some(id)
    {
        set_box_bar(id, at);
        send_select_word(ctx);
        return;
    }
    if let Some(id) = ctx.interaction_snapshot(|s| s.long_touched)
        && focused_box(ctx) != Some(id)
        && egui::TextEdit::load_state(ctx, id).is_some()
        && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
    {
        ctx.memory_mut(|m| m.request_focus(id));
        let press = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
        with(|s| {
            s.queue.push(press);
            s.long_press = Some((id, pos));
        });
        ctx.request_repaint();
        return;
    }
    let Some(id) = focused_box(ctx) else {
        with(|s| s.box_bar = None);
        return;
    };
    let touch = ctx.input(|i| i.any_touches() || i.has_touch_screen());
    let placed = with(|s| std::mem::take(&mut s.placed_bar));
    if let Some(r) = ctx.read_response(id).filter(|_| touch && !placed) {
        let at = r.interact_pointer_pos().or(ctx.input(|i| i.pointer.latest_pos())).unwrap_or(r.rect.center());
        if r.long_touched() {
            set_box_bar(id, at);
            send_select_word(ctx);
            return;
        }
        if r.double_clicked() || (r.drag_stopped() && box_selected(ctx, id)) {
            set_box_bar(id, at);
            return;
        }
    }
    let Some(b) = with(|s| s.box_bar) else { return };
    // Never over the strip: its buttons do the same, and stay in reach.
    let strip = with(|s| s.strip_bottom);
    let within = Rect::from_min_max(egui::pos2(within.left(), within.top().max(strip).min(within.bottom())), within.max);
    let (pressed_at, typed) = ctx.input(|i| {
        let typed = i.events.iter().any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut));
        (i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten(), typed)
    });
    let elsewhere = pressed_at.is_some_and(|p| !with(|s| s.last_rects.iter().any(|r| r.contains(p))));
    if b.id != id || typed || elsewhere {
        with(|s| s.box_bar = None);
        return;
    }
    if let Some(op) = bar(ctx, "text-box", b.at, within, box_can(ctx, id)) {
        if op != Op::SelectAll {
            with(|s| s.box_bar = None);
        }
        send(ctx, op);
    }
}

#[cfg(test)]
#[path = "clip_tests.rs"]
mod tests;
