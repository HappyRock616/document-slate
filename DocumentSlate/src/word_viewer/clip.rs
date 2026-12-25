//! Cut, copy, paste and select all in Word Slate, and selecting text by a long press (in the
//! viewer too, to copy from a document without editing it).

use super::*;
use crate::clip::{Can, Op};

impl WordViewer {
    fn has_selection(&self) -> bool {
        self.session.sel.anchor != self.session.sel.focus || self.session.cell_range().is_some()
    }

    pub fn can_clip(&self) -> Can {
        if self.editing { Can::editor(self.has_selection()) } else { Can::viewer(self.has_selection()) }
    }

    /// Do `op` on the document.
    pub fn clip(&mut self, op: Op) {
        match op {
            Op::Copy => self.copy_out(false),
            Op::Cut => self.copy_out(true),
            Op::Paste => self.paste_in(),
            Op::SelectAll => {
                // (Not a change, and the page stays where it is.)
                let _ = self.session.run("select.all", &serde_json::json!({}));
                self.refresh_fmt();
                self.refresh_selected_object();
                self.sel_bar = true;
                return;
            }
        }
        self.sel_bar = false;
        self.picking = false;
    }

    fn copy_out(&mut self, cut: bool) {
        if !self.has_selection() {
            return;
        }
        let r = if cut {
            self.run("edit.cut", serde_json::json!({}))
        } else {
            self.session.run("edit.copy", &serde_json::json!({})).inspect_err(|e| log::warn!("copy: {e}")).ok()
        };
        let Some(r) = r else {
            crate::links::note(if cut { "This can't be cut" } else { "This can't be copied" });
            return;
        };
        let s = |k: &str| r.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
        let text = s("text");
        self.own_clip = Some(text.clone());
        crate::clip::put(text, Some(s("html")), cut);
    }

    fn paste_in(&mut self) {
        let clip = crate::clip::get().unwrap_or_default();
        // Still our own copy: the engine puts it back complete (pictures, styles…). Anything
        // else comes in with the formatting it brought, or as plain text.
        let ours = self.own_clip.as_deref() == Some(clip.text.as_str());
        if clip.text.is_empty() && !ours {
            crate::links::note("Nothing to paste");
            return;
        }
        let mut p = serde_json::json!({});
        if !clip.text.is_empty() {
            p["text"] = serde_json::json!(clip.text);
        }
        if let Some(h) = clip.html.filter(|_| !ours) {
            p["html"] = serde_json::json!(h);
        }
        if self.run("edit.paste", p).is_none() {
            crate::links::note("Couldn't paste that here");
        }
    }

    #[cfg(test)]
    fn scroll_to_caret_pending(&self) -> bool {
        self.scroll_to_caret
    }

    /// Long press in the viewer: select the word at this page point. False when there's no text
    /// right there.
    pub(super) fn pick_word(&mut self, page: usize, x: f32, y: f32) -> bool {
        let Some(pos) = self.layout.hit(page, x, y, StoryRef::Body) else { return false };
        let before = self.session.sel.clone();
        self.session.sel = Selection { anchor: pos.clone(), focus: pos };
        let _ = self.session.run("select.word", &serde_json::json!({}));
        let sel = &self.session.sel;
        let on_it = sel.anchor != sel.focus
            && self
                .layout
                .selection_rects(&self.session.doc, &sel.anchor, &sel.focus, page)
                .into_iter()
                .any(|(p, r)| p == page && x >= r.x - 6.0 && x <= r.x + r.w + 6.0 && y >= r.y - 6.0 && y <= r.y + r.h + 6.0);
        if on_it {
            self.picking = true;
            self.sel_bar = true;
        } else {
            self.session.sel = before;
        }
        on_it
    }

    /// The pop-up menu next to the selection (or the caret). `around`: the selection on screen.
    pub(super) fn selection_bar(&mut self, ctx: &egui::Context, around: Option<egui::Rect>, within: egui::Rect) {
        if !self.sel_bar || self.scrolled {
            return;
        }
        let Some(around) = around else { return };
        if let Some(op) = crate::clip::bar(ctx, "word", around, within, self.can_clip()) {
            self.clip(op);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use serde_json::json;

    fn doc(text: &str) -> WordViewer {
        let mut v = WordViewer::open_bytes("t.txt", text.as_bytes()).expect("open");
        v.set_editing(true);
        v
    }

    fn text_of(v: &mut WordViewer) -> String {
        let sel = v.session.sel.clone();
        v.session.run("select.all", &json!({})).unwrap();
        let t = v.session.run("edit.copy", &json!({})).ok().and_then(|r| r["text"].as_str().map(str::to_owned)).unwrap_or_default();
        v.session.sel = sel;
        t
    }

    #[test]
    fn copy_cut_paste_in_one_document() {
        let mut v = doc("Hello brave world");
        assert!(!v.can_clip().copy && v.can_clip().paste);
        v.run("caret.docStart", json!({}));
        v.run("select.word", json!({}));
        v.run("format.bold", json!({}));
        v.dirty = false;
        assert!(v.can_clip().cut && v.can_clip().copy);
        v.clip(Op::Copy);
        assert!(!v.dirty, "copying changes nothing");
        let c = crate::clip::get().unwrap();
        assert_eq!(c.text.trim(), "Hello");
        let html = c.html.expect("the copy carries its formatting");
        assert!(html.contains("Hello") && !html.to_lowercase().contains("craft"), "{html}");
        v.run("caret.docEnd", json!({}));
        v.clip(Op::Paste);
        assert!(v.fmt_on("bold"), "pasted with its formatting");
        // Select all, cut, undo.
        v.dirty = false;
        v.scroll_to_caret = false;
        v.clip(Op::SelectAll);
        assert!(!v.dirty && !v.scroll_to_caret_pending(), "select all neither changes nor scrolls");
        v.clip(Op::Cut);
        assert!(v.dirty);
        assert!(crate::clip::get().unwrap().text.contains("brave world"));
        v.run("caret.docStart", json!({}));
        v.run("select.word", json!({}));
        assert!(!v.can_clip().copy, "the document is empty");
        v.run("edit.undo", json!({}));
        assert!(text_of(&mut v).contains("Hello brave world"));
    }

    /// From one document to another: the formatting comes along (as HTML). From another app: its
    /// HTML, or its plain text. An older copy of ours never comes back instead.
    #[test]
    fn paste_from_elsewhere() {
        let mut a = doc("Bold words here");
        a.run("caret.docStart", json!({}));
        a.run("select.word", json!({}));
        a.run("format.bold", json!({}));
        a.clip(Op::Copy);
        let mut b = doc("Second: ");
        b.run("caret.docEnd", json!({}));
        b.clip(Op::Paste);
        assert!(text_of(&mut b).starts_with("Second: Bold"));
        assert!(b.fmt_on("bold"), "formatting kept between documents");

        crate::clip::put("plain\ntwo lines".into(), None, false);
        a.run("caret.docEnd", json!({}));
        a.clip(Op::Paste);
        let t = text_of(&mut a);
        assert!(t.contains("plain") && t.contains("two lines"), "{t}");

        crate::clip::put("slanted".into(), Some("<p><i>slanted</i></p>".into()), false);
        a.run("caret.docEnd", json!({}));
        a.clip(Op::Paste);
        assert!(text_of(&mut a).contains("slanted"));
        assert!(a.fmt_on("italic"), "another app's formatting is kept");
    }

    /// Viewer: a long press on a word selects it for copying, one off the text doesn't; the
    /// document isn't changed, and nothing can be cut or pasted.
    #[test]
    fn viewer_long_press_selects_to_copy() {
        let mut v = WordViewer::open_bytes("t.txt", b"Hello brave world").expect("open");
        let c = v.layout.caret(&wordcraft_engine::doc::Pos::body(0, 8)).expect("caret");
        assert!(!v.pick_word(0, c.x, c.top + 500.0), "nothing there");
        assert!(!v.picking);
        assert!(v.pick_word(0, c.x, c.top + c.height / 2.0));
        let can = v.can_clip();
        assert!(can.copy && !can.cut && !can.paste);
        v.clip(Op::Copy);
        assert_eq!(crate::clip::get().unwrap().text.trim(), "brave");
        assert!(!v.dirty && !v.picking);
    }
    /// A phone screen showing one document, touched with a finger.
    struct Phone {
        ctx: egui::Context,
        v: WordViewer,
        t: f64,
        page: egui::Vec2,
    }

    impl Phone {
        fn new(v: WordViewer) -> Self {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let mut p = Self { ctx, v, t: 0.0, page: egui::Vec2::ZERO };
            p.frame(vec![]);
            p.frame(vec![]);
            p
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.t += 1.0 / 30.0;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(393.0, 851.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let v = &mut self.v;
            let mut at = egui::Vec2::ZERO;
            let mut out = self.ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    at = egui::vec2(PAGE_GAP, PAGE_GAP) + ui.max_rect().min.to_vec2();
                    v.show(ui);
                });
            });
            out.textures_delta.clear();
            self.page = at;
        }

        fn scale(&self) -> f32 {
            (393.0 - 2.0 * PAGE_GAP) / self.v.layout.pages[0].w
        }

        /// The middle of the line at `off` on screen, and the bottom of it.
        fn at(&self, off: usize) -> (egui::Pos2, egui::Pos2) {
            let c = self.v.layout.caret(&wordcraft_engine::doc::Pos::body(0, off)).expect("caret");
            let p = |y: f32| (egui::vec2(c.x, y) * self.scale() + self.page).to_pos2();
            (p(c.top + c.height / 2.0), p(c.top + c.height))
        }

        fn touch(&mut self, p: egui::Pos2, down: bool) {
            let phase = if down { egui::TouchPhase::Start } else { egui::TouchPhase::End };
            let touch = egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: p, force: None };
            let button = egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
            self.frame(if down { vec![touch, egui::Event::PointerMoved(p), button] } else { vec![touch, button, egui::Event::PointerGone] });
        }

        fn hold(&mut self, p: egui::Pos2) {
            self.touch(p, true);
            for _ in 0..40 {
                self.frame(vec![]);
            }
            self.touch(p, false);
            self.frame(vec![]);
            self.t += 1.0;
        }

        /// Drag through these points, a few steps each, then let go.
        fn drag(&mut self, from: egui::Pos2, through: &[egui::Pos2]) {
            self.touch(from, true);
            self.frame(vec![]);
            let mut last = from;
            for &to in through {
                for i in 1..=12 {
                    self.frame(vec![egui::Event::PointerMoved(last + (to - last) * (i as f32 / 12.0))]);
                }
                last = to;
            }
            self.touch(last, false);
            self.frame(vec![]);
            self.t += 1.0;
        }

        fn copied(&mut self) -> String {
            let r = self.v.session.run("edit.copy", &json!({})).ok();
            r.and_then(|r| r["text"].as_str().map(str::to_owned)).unwrap_or_default().trim().to_owned()
        }
    }

    /// Small text on a phone: touching a handle anywhere on its knob changes nothing by itself,
    /// dragging it moves that end, and it may go past the other end and back.
    #[test]
    fn dragging_the_handles() {
        for editing in [false, true] {
            let mut v = WordViewer::open_bytes("t.txt", b"one two three four five\nsecond line\nthird line").expect("open");
            v.set_editing(editing);
            let mut p = Phone::new(v);
            let (word, _) = p.at(10);
            p.hold(word);
            assert_eq!(p.copied(), "three", "editing {editing}");
            let knob = |p: &Phone, off: usize| p.at(off).1 + egui::vec2(0.0, 13.0);
            // Touched off center, not moved: still the same word.
            let k = knob(&p, 13) + egui::vec2(6.0, 9.0);
            p.drag(k, &[k]);
            assert_eq!(p.copied(), "three", "editing {editing}");
            // The right one to the end of "four".
            let to = k + (p.at(18).0 - p.at(13).0);
            p.drag(k, &[to]);
            assert_eq!(p.copied(), "three four", "editing {editing}");
            // Then past the left one to the start of "one".
            let k = knob(&p, 18);
            let to = k + (p.at(0).0 - p.at(18).0);
            p.drag(k, &[to]);
            assert_eq!(p.copied(), "one two", "editing {editing}");
            // Stopping right on the other end keeps something selected.
            let k = knob(&p, 0);
            let to = k + (p.at(8).0 - p.at(0).0);
            p.drag(k, &[to]);
            assert!(p.v.has_selection(), "editing {editing}");
            assert!(editing || p.v.picking);
        }
    }
}
