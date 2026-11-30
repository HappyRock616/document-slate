//! A password card (like the link pop-up): the shell draws it over everything, Back or Cancel
//! closes it. Used for a spreadsheet's "password to modify" (asked when Edit is tapped) and for
//! opening a password-protected (encrypted) workbook. The password is handed back once and never
//! stored.
use egui::{Color32, RichText};
use std::sync::Mutex;

/// What the password is for (the shell routes the answer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Retry opening the file the shell set aside.
    OpenFile,
    /// Let the open document be edited.
    Modify,
}

struct Prompt {
    purpose: Purpose,
    title: String,
    message: String,
    action: String,
    pw: String,
    error: Option<String>,
    focus: bool,
}

static PROMPT: Mutex<Option<Prompt>> = Mutex::new(None);
/// The last card's wording (purpose, title, message, action), for [`retry`].
static LAST: Mutex<Option<(Purpose, String, String, String)>> = Mutex::new(None);
/// The answer: `Some(password)` or `None` (cancelled).
static ANSWER: Mutex<Option<(Purpose, Option<String>)>> = Mutex::new(None);

/// Show the card. `error` (e.g. "That password isn't right.") shows under the field.
pub fn ask(purpose: Purpose, title: &str, message: &str, action: &str, error: Option<&str>) {
    if let Ok(mut l) = LAST.lock() {
        *l = Some((purpose, title.into(), message.into(), action.into()));
    }
    if let Ok(mut g) = PROMPT.lock() {
        *g = Some(Prompt {
            purpose,
            title: title.into(),
            message: message.into(),
            action: action.into(),
            pw: String::new(),
            error: error.map(str::to_owned),
            focus: true,
        });
    }
}

/// Show the last card again, same wording, with `error` under the field (wrong password).
pub fn retry(error: &str) {
    let last = LAST.lock().ok().and_then(|g| g.clone());
    if let Some((purpose, title, message, action)) = last {
        ask(purpose, &title, &message, &action, Some(error));
    }
}

pub fn is_open() -> bool {
    PROMPT.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Back pressed: cancel the card if it's open.
pub fn back() -> bool {
    let Some(p) = PROMPT.lock().ok().and_then(|mut g| g.take()) else { return false };
    answer(p.purpose, None);
    true
}

/// The password the user entered (or `None` for Cancel), once.
pub fn take_answer() -> Option<(Purpose, Option<String>)> {
    ANSWER.lock().ok().and_then(|mut g| g.take())
}

fn answer(purpose: Purpose, pw: Option<String>) {
    if let Ok(mut g) = ANSWER.lock() {
        *g = Some((purpose, pw));
    }
}

pub fn draw(ctx: &egui::Context, top: f32, bottom: f32) {
    let Ok(mut guard) = PROMPT.lock() else { return };
    let Some(p) = guard.as_mut() else { return };
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("password-scrim")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(130));
    });
    let width = (screen.width() - 32.0).min(460.0);
    let fill = ctx.global_style().visuals.panel_fill;
    // Sit in the upper part of the screen so the keyboard doesn't cover the field.
    let y = screen.top() + top + (screen.height() - top - bottom) * 0.3;
    let mut done: Option<Option<String>> = None;
    egui::Area::new(egui::Id::unique("password-card"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(egui::pos2(screen.center().x, y))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(fill)
                .corner_radius(16)
                .inner_margin(16)
                .shadow(egui::Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(110) })
                .show(ui, |ui| {
                    ui.set_width(width - 32.0);
                    ui.label(RichText::new(&p.title).size(18.0).strong());
                    ui.add_space(4.0);
                    ui.label(RichText::new(&p.message).weak());
                    ui.add_space(8.0);
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut p.pw)
                            .password(true)
                            .hint_text("Password")
                            .desired_width(f32::INFINITY)
                            .margin(egui::vec2(8.0, 9.0)),
                    );
                    if std::mem::take(&mut p.focus) {
                        r.request_focus();
                    }
                    if let Some(e) = &p.error {
                        ui.label(RichText::new(e).color(Color32::from_rgb(0xE0, 0x6A, 0x62)));
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new("Cancel").size(16.0)).min_size(egui::vec2(96.0, 40.0))).clicked() {
                            done = Some(None);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let go = ui.add_enabled(!p.pw.is_empty(), egui::Button::new(RichText::new(&p.action).size(16.0).strong()).min_size(egui::vec2(96.0, 40.0)));
                            if go.clicked() || (enter && !p.pw.is_empty()) {
                                done = Some(Some(std::mem::take(&mut p.pw)));
                            }
                        });
                    });
                });
        });
    if let Some(result) = done {
        let purpose = p.purpose;
        *guard = None;
        drop(guard);
        answer(purpose, result);
    }
}
