//! The clipboard strip, the pop-up menu and text boxes, with real frames and touches.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

/// How wide the strip's buttons are here.
const W: f32 = 48.0;

/// A phone screen with the strip on top and one text box under it.
struct Phone {
    ctx: egui::Context,
    text: String,
    t: f64,
    shown: Vec<Rect>,
    strip: Rect,
}

const BOX: &str = "phone-box";

impl Phone {
    fn new(text: &str) -> Self {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut p = Self { ctx, text: text.to_owned(), t: 0.0, shown: Vec::new(), strip: Rect::NOTHING };
        p.frame(vec![]);
        p.frame(vec![]);
        p
    }

    fn id() -> Id {
        Id::unique(BOX)
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.t += 1.0 / 30.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(393.0, 851.0))),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        feed(&mut raw);
        let text = &mut self.text;
        let mut bar_area = Rect::NOTHING;
        let mut out = self.ctx.run_ui(raw, |ui| {
            begin(ui.ctx());
            egui::Panel::top("top").show(ui, |ui| {
                let can = focused_box(ui.ctx()).map_or(Can::default(), |id| box_can(ui.ctx(), id));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    bar_area = Rect::from_min_size(ui.cursor().min, egui::vec2(4.0 * W, crate::chrome::EDIT_BAR));
                    if let Some(op) = strip(ui, can, Color32::WHITE, W) {
                        send(ui.ctx(), op);
                    }
                });
            });
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(200.0);
                ui.add(egui::TextEdit::singleline(text).id(Self::id()).desired_width(300.0));
            });
            text_boxes(ui.ctx(), ui.ctx().content_rect());
            end(ui.ctx());
        });
        out.textures_delta.clear();
        self.strip = bar_area;
        self.shown = with(|s| s.rects.clone());
    }

    fn touch(&mut self, p: egui::Pos2, down: bool) {
        let phase = if down { egui::TouchPhase::Start } else { egui::TouchPhase::End };
        let touch = egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: p, force: None };
        let button = egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        self.frame(if down { vec![touch, egui::Event::PointerMoved(p), button] } else { vec![touch, button, egui::Event::PointerGone] });
    }

    fn tap(&mut self, p: egui::Pos2) {
        self.touch(p, true);
        self.touch(p, false);
        self.frame(vec![]);
        self.frame(vec![]);
        self.t += 1.0;
    }

    fn hold(&mut self, p: egui::Pos2) {
        self.touch(p, true);
        for _ in 0..40 {
            self.frame(vec![]);
        }
        self.touch(p, false);
        self.frame(vec![]);
        self.frame(vec![]);
        self.t += 1.0;
    }

    fn selected(&self) -> String {
        let Some(r) = egui::TextEdit::load_state(&self.ctx, Self::id()).and_then(|s| s.cursor.char_range()) else { return String::new() };
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        self.text.chars().skip(a).take(b - a).collect()
    }

    fn box_rect(&self) -> Rect {
        self.ctx.read_response(Self::id()).unwrap().rect
    }

    /// The middle of a strip button.
    fn button(&self, op: Op) -> egui::Pos2 {
        let i = Op::ALL.iter().position(|o| *o == op).unwrap() as f32;
        egui::pos2(self.strip.left() + W * (i + 0.5), self.strip.center().y)
    }
}

/// A long press in a text box selects the word under it and opens the menu, also when the finger
/// is on the word's first letter; tapping elsewhere closes the menu.
#[test]
fn long_press_in_a_text_box_selects_the_word_and_opens_the_menu() {
    let mut p = Phone::new("alpha bravo charlie");
    let r = p.box_rect();
    p.hold(egui::pos2(r.left() + 6.0, r.center().y));
    assert_eq!(p.selected(), "alpha");
    assert_eq!(p.shown.len(), 2, "strip and menu: {:?}", p.shown);
    p.tap(egui::pos2(r.left() + 60.0, r.center().y));
    assert_eq!(p.selected(), "");
    assert_eq!(p.shown.len(), 1, "the menu is gone");
    p.hold(egui::pos2(r.left() + 60.0, r.center().y));
    assert_eq!(p.selected(), "bravo");
}

/// The strip works on the text box being typed in, which keeps the focus (and so the keyboard).
#[test]
fn strip_cuts_copies_and_pastes_in_a_text_box() {
    let mut p = Phone::new("alpha bravo charlie");
    let r = p.box_rect();
    p.hold(egui::pos2(r.left() + 60.0, r.center().y));
    assert_eq!(p.selected(), "bravo");
    p.tap(p.button(Op::Copy));
    assert_eq!(focused_box(&p.ctx), Some(Phone::id()), "Copy keeps the text box focused");
    assert_eq!(get().unwrap().text, "bravo");
    assert_eq!(p.text, "alpha bravo charlie");
    p.tap(p.button(Op::Cut));
    assert_eq!(p.text, "alpha  charlie");
    p.tap(p.button(Op::Paste));
    p.tap(p.button(Op::Paste));
    assert_eq!(p.text, "alpha bravobravo charlie");
    p.tap(p.button(Op::SelectAll));
    assert_eq!(p.selected(), p.text);
    // Text from another app.
    put("from outside".into(), None, false);
    p.tap(p.button(Op::Paste));
    assert_eq!(p.text, "from outside");
    // A tap anywhere else still ends the typing, as before.
    p.tap(egui::pos2(200.0, 700.0));
    assert_eq!(focused_box(&p.ctx), None);
}

/// The menu stays on the screen, next to the selection.
#[test]
fn menu_stays_inside_the_screen() {
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(393.0, 851.0));
    let within = Rect::from_min_max(egui::pos2(0.0, 120.0), egui::pos2(393.0, 500.0));
    let spots = [
        Rect::from_min_size(egui::pos2(5.0, 300.0), egui::vec2(30.0, 20.0)),
        Rect::from_min_size(egui::pos2(370.0, 300.0), egui::vec2(20.0, 20.0)),
        Rect::from_min_size(egui::pos2(100.0, 125.0), egui::vec2(60.0, 20.0)),
        Rect::from_min_size(egui::pos2(100.0, 485.0), egui::vec2(60.0, 20.0)),
        // Selections taller than the view, or scrolled out of it.
        Rect::from_min_size(egui::pos2(20.0, -900.0), egui::vec2(350.0, 4000.0)),
        Rect::from_min_size(egui::pos2(20.0, 2000.0), egui::vec2(350.0, 40.0)),
    ];
    for around in spots {
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                begin(ui.ctx());
                bar(ui.ctx(), "test", around, within, Can::editor(true));
            });
            out.textures_delta.clear();
        }
        let r = with(|s| s.rects[0]);
        assert!(within.contains_rect(r), "{around:?} -> {r:?}");
    }
}
