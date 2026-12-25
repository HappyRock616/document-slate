//! Document Slate's mobile "chrome": the bars, buttons and overlays every app (Word, Grid, Deck,
//! Page Slate) shares, so they look and behave the same.
//!
//! - Touch targets are at least 48 dp (Android guideline); icons are upstream WordCraft's
//!   code-drawn set (src/icons.rs), 24 dp, with a short label under them in tool rows.
//! - Viewer mode: floating bars over a full-screen document. They auto-hide a few seconds after
//!   they appear or as soon as the page scrolls; a tap on the page brings them back
//!   ([`AutoHide`]). A page counter pill shows while scrolling ([`page_pill`]).
//! - Edit mode: the bars stay (you need them while editing).

use eframe::egui::{self, Color32, Rect, Sense, Vec2};

use crate::icons;

/// Minimum touch target (dp ≈ egui points on Android).
pub const TOUCH: f32 = 48.0;
/// Icon size inside buttons.
pub const ICON: f32 = 24.0;
/// How long viewer bars stay up after appearing, seconds.
const SHOW_FOR: f64 = 3.5;

/// Draw one of upstream's icons centred in `r`.
pub fn icon(painter: &egui::Painter, r: Rect, name: &str, fg: Color32, accent: Color32) {
    let r = Rect::from_center_size(r.center(), Vec2::splat(ICON.min(r.width()).min(r.height())));
    icons::paint(painter, r, name, fg, accent);
}

/// A round icon-only button for bars (48×48). `fg` draws the icon (light on accent bars).
pub fn bar_button(ui: &mut egui::Ui, name: &str, hint: &str, fg: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(TOUCH), Sense::click());
    let p = ui.painter();
    if resp.is_pointer_button_down_on() {
        p.circle_filled(r.center(), TOUCH / 2.0 - 2.0, Color32::from_white_alpha(60));
    }
    icon(p, r, name, fg, fg);
    resp.on_hover_text(hint)
}

/// Height of the edit-mode top bar (under the status bar): one row, as slim as a finger allows.
pub const EDIT_BAR: f32 = 44.0;

/// An icon-only button of the edit-mode top bar, `w` wide. Dimmed when it can't be used now.
pub fn slim_button(ui: &mut egui::Ui, name: &str, hint: &str, fg: Color32, w: f32, enabled: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, EDIT_BAR), if enabled { Sense::click() } else { Sense::hover() });
    let fg = if enabled { fg } else { fg.gamma_multiply(0.45) };
    let p = ui.painter();
    if resp.is_pointer_button_down_on() {
        p.circle_filled(r.center(), EDIT_BAR.min(w) / 2.0 - 1.0, Color32::from_white_alpha(60));
    }
    if name == "selectAll" {
        select_all_icon(p, r.center(), fg);
    } else {
        icon(p, r, name, fg, fg);
    }
    resp.on_hover_text(hint)
}

/// A dashed frame around lines of text (upstream has no icon for "select all").
fn select_all_icon(p: &egui::Painter, c: egui::Pos2, fg: Color32) {
    let stroke = egui::Stroke::new(1.7, fg);
    let r = Rect::from_center_size(c, Vec2::splat(18.0));
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    p.extend(egui::Shape::dashed_line(&corners, stroke, 3.6, 3.6));
    for (y, w) in [(-3.5, 9.0), (0.0, 9.0), (3.5, 6.0)] {
        p.line_segment([c + egui::vec2(-4.5, y), c + egui::vec2(w - 4.5, y)], stroke);
    }
}

/// Word Slate's code/document switch for the accent bars: a two-part pill, `</>` (code) and a
/// page (document), the active half filled white. A tap anywhere switches.
pub const MODE_SWITCH_W: f32 = 84.0;
pub fn mode_switch(ui: &mut egui::Ui, code_on: bool, app: Color32, h: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(MODE_SWITCH_W, h), Sense::click());
    let pill = Rect::from_center_size(r.center(), egui::vec2(MODE_SWITCH_W - 6.0, 34.0));
    let p = ui.painter();
    let fg = crate::theme::ON_ACCENT;
    p.rect_stroke(pill, 17.0, egui::Stroke::new(1.5, fg.gamma_multiply(0.85)), egui::StrokeKind::Inside);
    let half_w = pill.width() / 2.0;
    let left = Rect::from_min_size(pill.min, egui::vec2(half_w, pill.height()));
    let right = Rect::from_min_size(egui::pos2(pill.center().x, pill.top()), egui::vec2(half_w, pill.height()));
    let on = if code_on { left } else { right };
    let fill = if resp.is_pointer_button_down_on() { Color32::from_gray(225) } else { Color32::WHITE };
    p.rect_filled(on.shrink(2.5), 15.0, fill);
    let (code_c, doc_c) = if code_on { (app, fg) } else { (fg, app) };
    p.text(left.center(), egui::Align2::CENTER_CENTER, "</>", egui::FontId::monospace(14.0), code_c);
    icons::paint(p, Rect::from_center_size(right.center(), Vec2::splat(20.0)), "file", doc_c, doc_c);
    resp.on_hover_text(if code_on { "Code view (tap for the document view)" } else { "Document view (tap for the code view)" })
}

/// Icon colors of the viewer bar's actions (drawn on white discs over the app color).
pub mod action {
    use eframe::egui::Color32;
    pub const SEARCH: Color32 = Color32::from_rgb(0x4A, 0x5B, 0xD4);
    pub const SHARE: Color32 = Color32::from_rgb(0x1E, 0x90, 0x82);
    pub const PRINT: Color32 = Color32::from_rgb(0x4E, 0x5D, 0x6C);
    pub const OCR: Color32 = Color32::from_rgb(0x7A, 0x4C, 0xC2);
}

/// Height of the viewer bar's action row (labeled buttons under the title row).
pub const ACTION_ROW: f32 = 58.0;

/// Viewer-bar action: a full-color icon on a white disc with a short white label under it.
/// `color` draws the icon's line work, `accent` its highlights.
pub fn labeled_bar_button(ui: &mut egui::Ui, name: &str, label: &str, color: Color32, accent: Color32, w: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, ACTION_ROW), Sense::click());
    let p = ui.painter();
    let down = resp.is_pointer_button_down_on();
    let c = egui::pos2(r.center().x, r.top() + 20.0);
    p.circle_filled(c, 17.0, if down { Color32::from_gray(225) } else { Color32::WHITE });
    icons::paint(p, Rect::from_center_size(c, Vec2::splat(22.0)), name, color, accent);
    p.text(egui::pos2(r.center().x, r.bottom() - 9.0), egui::Align2::CENTER_CENTER, label, crate::theme::semibold(12.0), crate::theme::ON_ACCENT);
    resp.on_hover_text(label)
}

/// The viewer bar's Edit button: a white pill with the app-colored pencil and a bold "Edit",
/// the most prominent thing on the bar.
pub fn edit_pill(ui: &mut egui::Ui, label: &str, app: Color32, w: f32) -> egui::Response {
    let (row, resp) = ui.allocate_exact_size(egui::vec2(w, ACTION_ROW), Sense::click());
    let r = Rect::from_center_size(row.center(), egui::vec2(w - 8.0, 44.0));
    let p = ui.painter();
    let down = resp.is_pointer_button_down_on();
    p.rect_filled(r, 22.0, if down { Color32::from_gray(225) } else { Color32::WHITE });
    let font = crate::theme::semibold(17.0);
    let galley = p.layout_no_wrap(label.to_owned(), font, app);
    let total = 26.0 + 8.0 + galley.size().x;
    let x0 = r.center().x - total / 2.0;
    icons::paint(p, Rect::from_center_size(egui::pos2(x0 + 13.0, r.center().y), Vec2::splat(26.0)), "pencil", app, Color32::from_rgb(0xE0, 0x9A, 0x10));
    p.galley(egui::pos2(x0 + 34.0, r.center().y - galley.size().y / 2.0), galley, app);
    resp.on_hover_text(label)
}

/// Icon size in the edit-mode bottom bar.
const BAR_ICON: f32 = 22.0;
/// Height of a tool-row button and of the tab row under it.
pub const TOOL_H: f32 = 50.0;
pub const TABS_H: f32 = 46.0;

/// A tool-row button: icon with a short label under it. `on` = active (e.g. Bold at the caret),
/// shown with a tinted rounded background.
pub fn tool(ui: &mut egui::Ui, name: &str, label: &str, on: bool, accent: Color32) -> egui::Response {
    tool_with(ui, label, on, accent, |p, r, fg| icons::paint(p, r, name, fg, accent))
}

/// [`tool`] with its own drawing: `draw` gets the icon's square and the line color.
pub fn tool_with(ui: &mut egui::Ui, label: &str, on: bool, accent: Color32, draw: impl FnOnce(&egui::Painter, Rect, Color32)) -> egui::Response {
    let fg = ui.visuals().text_color();
    let (r, resp) = ui.allocate_exact_size(egui::vec2(60.0, TOOL_H), Sense::click());
    let p = ui.painter();
    let bg = if on {
        Some(accent.gamma_multiply(0.30))
    } else if resp.is_pointer_button_down_on() {
        Some(fg.gamma_multiply(0.12))
    } else {
        None
    };
    if let Some(bg) = bg {
        p.rect_filled(r.shrink2(egui::vec2(2.0, 1.0)), 10.0, bg);
    }
    draw(p, Rect::from_center_size(egui::pos2(r.center().x, r.top() + 17.0), Vec2::splat(BAR_ICON)), fg);
    p.text(
        egui::pos2(r.center().x, r.bottom() - 10.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.0),
        fg.gamma_multiply(0.85),
    );
    resp
}

/// One tab of the row under the tools, in `r`: icon and label, the current one in the app's color
/// with a bar under it. `draw` gets the icon's square and the line color.
pub fn tab(ui: &egui::Ui, r: Rect, label: &str, selected: bool, accent: Color32, draw: impl FnOnce(&egui::Painter, Rect, Color32)) {
    let fg = if selected { accent } else { ui.visuals().text_color().gamma_multiply(0.7) };
    let p = ui.painter();
    draw(p, Rect::from_center_size(egui::pos2(r.center().x, r.top() + 14.0), Vec2::splat(BAR_ICON)), fg);
    p.text(egui::pos2(r.center().x, r.bottom() - 12.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.5), fg);
    if selected {
        p.rect_filled(Rect::from_center_size(egui::pos2(r.center().x, r.bottom() - 2.0), egui::vec2(28.0, 3.0)), 1.5, accent);
    }
}

/// A tool-row button that opens a small pop-up menu of less-used choices.
pub fn tool_menu(ui: &mut egui::Ui, name: &str, label: &str, accent: Color32, menu: impl FnOnce(&mut egui::Ui)) {
    let resp = tool(ui, name, label, false, accent);
    // Tool rows sit at the bottom, right above the keyboard: open the menu UPWARDS, and let a
    // long menu scroll inside the space above the button instead of running under the keyboard.
    let room = (resp.rect.top() - ui.ctx().content_rect().top() - 48.0).max(160.0);
    egui::Popup::menu(&resp)
        .align(egui::RectAlign::TOP_START)
        .align_alternatives(&[egui::RectAlign::TOP_END, egui::RectAlign::TOP])
        .show(|ui| {
            ui.set_min_width(180.0);
            ui.style_mut().spacing.button_padding = egui::vec2(12.0, 10.0);
            egui::ScrollArea::vertical().max_height(room).show(ui, menu);
        });
}

/// Soft fades at the ends of a sideways-scrolling tool row, with a chevron, so it's clear that
/// more tools are off-screen (a swipe reveals them).
pub fn scroll_hints<R>(ui: &egui::Ui, out: &egui::scroll_area::ScrollAreaOutput<R>) {
    // Just the row: the scroll area itself can be taller than its tools.
    let mut r = out.inner_rect;
    r.max.y = r.max.y.min(r.top() + out.content_size.y);
    let hidden_right = out.content_size.x - out.state.clamped_offset().x - r.width();
    let hidden_left = out.state.clamped_offset().x;
    let bg = ui.visuals().panel_fill;
    let fg = ui.visuals().text_color().gamma_multiply(0.8);
    let painter = ui.painter_at(r);
    for (show, right) in [(hidden_right > 2.0, true), (hidden_left > 2.0, false)] {
        if !show {
            continue;
        }
        const W: f32 = 36.0;
        let band = if right {
            egui::Rect::from_min_max(egui::pos2(r.right() - W, r.top()), r.max)
        } else {
            egui::Rect::from_min_max(r.min, egui::pos2(r.left() + W, r.bottom()))
        };
        // Gradient: transparent -> panel colour towards the edge.
        let clear = egui::Color32::TRANSPARENT;
        let (l, rr) = if right { (clear, bg) } else { (bg, clear) };
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(band.left_top(), l);
        mesh.colored_vertex(band.right_top(), rr);
        mesh.colored_vertex(band.right_bottom(), rr);
        mesh.colored_vertex(band.left_bottom(), l);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
        let d = if right { 1.0 } else { -1.0 };
        let c = if right { egui::pos2(band.right() - 9.0, band.center().y) } else { egui::pos2(band.left() + 9.0, band.center().y) };
        painter.line(vec![c + egui::vec2(-4.0 * d, -7.0), c + egui::vec2(3.0 * d, 0.0), c + egui::vec2(-4.0 * d, 7.0)], egui::Stroke::new(2.5, fg));
    }
}

/// A full-width menu entry with a comfortable touch height.
pub fn menu_item(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(egui::Button::new(text).min_size(egui::vec2(ui.available_width(), 40.0))).clicked()
}

/// A thin vertical divider between groups in a tool row.
pub fn divider(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(9.0, TOOL_H - 12.0), Sense::hover());
    let c = ui.visuals().text_color().gamma_multiply(0.2);
    ui.painter().line_segment([r.center_top(), r.center_bottom()], egui::Stroke::new(1.0, c));
}

/// Viewer bars that show for a few seconds, hide on scroll, and come back on a tap.
pub struct AutoHide {
    visible: bool,
    shown_at: f64,
    /// Kept up regardless (search open, a menu open…).
    pub pinned: bool,
}

impl Default for AutoHide {
    fn default() -> Self {
        Self { visible: true, shown_at: -1.0, pinned: false }
    }
}

impl AutoHide {
    pub fn show(&mut self, now: f64) {
        self.visible = true;
        self.shown_at = now;
    }

    pub fn toggle(&mut self, now: f64) {
        if self.visible { self.visible = false } else { self.show(now) }
    }

    /// Call once a frame. Returns how visible the bars are (0 = hidden … 1 = shown), animated.
    pub fn update(&mut self, ctx: &egui::Context, scrolled: bool) -> f32 {
        let now = ctx.input(|i| i.time);
        if self.shown_at < 0.0 {
            self.shown_at = now;
        }
        if self.pinned {
            self.visible = true;
            self.shown_at = now;
        } else if self.visible && (scrolled || now - self.shown_at > SHOW_FOR) {
            self.visible = false;
        }
        if self.visible && !self.pinned {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((SHOW_FOR - (now - self.shown_at)).max(0.05)));
        }
        ctx.animate_bool_with_time(egui::Id::unique("slate-bars"), self.visible, 0.18)
    }
}

/// The "3 / 12" page counter: a dark pill near the bottom, `opacity` 0…1.
pub fn page_pill(ctx: &egui::Context, text: &str, opacity: f32, bottom_inset: f32) {
    if opacity <= 0.01 {
        return;
    }
    let screen = ctx.content_rect();
    let font = egui::FontId::proportional(15.0);
    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, Color32::WHITE));
    let size = galley.size() + egui::vec2(28.0, 14.0);
    let pos = egui::pos2(screen.center().x - size.x / 2.0, screen.bottom() - bottom_inset - size.y - 28.0);
    egui::Area::new(egui::Id::unique("slate-page-pill"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .interactable(false)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(r, size.y / 2.0, Color32::from_black_alpha((170.0 * opacity) as u8));
            ui.painter().galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE.gamma_multiply(opacity));
        });
}

/// A short message pill near the bottom (saved, errors…), like an Android toast.
pub fn toast(ctx: &egui::Context, text: &str, bottom_inset: f32) {
    if text.is_empty() {
        return;
    }
    let screen = ctx.content_rect();
    let max_w = (screen.width() - 48.0).max(120.0);
    let font = egui::FontId::proportional(14.0);
    // Engine messages can name the upstream apps; show ours.
    let galley = ctx.fonts_mut(|f| f.layout(crate::rebrand::rename(text), font, Color32::WHITE, max_w - 28.0));
    let size = galley.size() + egui::vec2(28.0, 18.0);
    let pos = egui::pos2(screen.center().x - size.x / 2.0, screen.bottom() - bottom_inset - size.y - 84.0);
    egui::Area::new(egui::Id::unique("slate-toast")).order(egui::Order::Foreground).fixed_pos(pos).interactable(false).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect_filled(r, 12.0, Color32::from_rgba_unmultiplied(30, 33, 36, 235));
        ui.painter().galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE);
    });
}
