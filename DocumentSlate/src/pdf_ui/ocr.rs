//! Page Slate › OCR: recognize the text of scanned pages and add it as an invisible, searchable
//! layer (the page looks the same). Runs on a background thread, one page at a time, with a
//! progress card and Cancel; the words land as ONE undoable step, and the file is only changed on
//! disk when the user saves (Save keeps the original bytes and appends the change).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use eframe::egui;
use slate_pdf::OcrResult;

use super::PdfScreen;

/// A recognition job in flight.
pub(crate) struct OcrRun {
    rx: mpsc::Receiver<Result<OcrResult, String>>,
    done: Arc<AtomicUsize>,
    total: usize,
    cancel: Arc<AtomicBool>,
    /// Saving right after (the scanner's automatic OCR): what to say when it's finished.
    pub(crate) then: Option<&'static str>,
}

impl PdfScreen {
    /// Start recognizing every page that has no text yet.
    pub(crate) fn start_ocr(&mut self) {
        if self.ocr.is_some() {
            self.say("Text recognition is already running");
            return;
        }
        let Some(doc) = self.doc.as_ref() else { return };
        if let Some(why) = doc.read_only_reason() {
            self.say(format!("Can't add text: {why}"));
            return;
        }
        let Some(task) = doc.ocr_task() else { return };
        let total = task.pages();
        let done = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (d, c) = (done.clone(), cancel.clone());
        let spawned = std::thread::Builder::new().name("ocr".into()).spawn(move || {
            let result = crate::ocr_models::ensure().and_then(|()| {
                task.run(|n, _| {
                    d.store(n, Ordering::Relaxed);
                    !c.load(Ordering::Relaxed)
                })
                .map_err(|e| e.to_string())
            });
            let _ = tx.send(result);
        });
        match spawned {
            Ok(_) => self.ocr = Some(OcrRun { rx, done, total, cancel, then: None }),
            Err(e) => self.say(format!("Couldn't start text recognition: {e}")),
        }
    }

    /// Whether a job is running (the shell keeps the bars up and repaints meanwhile).
    pub(crate) fn ocr_running(&self) -> bool {
        self.ocr.is_some()
    }

    /// Pick up a finished job and apply it. Call once a frame.
    pub(crate) fn poll_ocr(&mut self, ctx: &egui::Context) {
        let Some(run) = self.ocr.as_ref() else { return };
        let got = match run.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("text recognition stopped unexpectedly".into()),
        };
        let then = run.then;
        self.ocr = None;
        let result = match got {
            Ok(r) => r,
            Err(e) => {
                self.say(super::capitalise(&e));
                return;
            }
        };
        let cancelled = result.cancelled;
        let Some(doc) = self.doc.as_mut() else { return };
        match doc.apply_ocr(&result) {
            Ok(s) if s.words == 0 => self.say(if cancelled {
                "Stopped. No text found on the pages read so far".to_owned()
            } else if s.pages_read == 0 && s.pages_skipped > 0 {
                "No scanned pages: every page already has text".to_owned()
            } else {
                "No text found".to_owned()
            }),
            Ok(s) => {
                let pages = if s.pages_read == 1 { "1 page".to_owned() } else { format!("{} pages", s.pages_read) };
                let tail = then.unwrap_or(if self.editing { "Save to keep it" } else { "Edit › Save to keep it" });
                self.say(format!("{}Text recognized: {} words on {pages}. {tail}", if cancelled { "Stopped early. " } else { "" }, s.words));
            }
            Err(e) => self.say(format!("Couldn't add the text: {e}")),
        }
        self.v.clear_textures = true;
        self.cache.generation = None;
        self.refresh();
    }

    /// The progress card while a job runs: "Recognizing text… page 2 of 5" and Cancel.
    pub(crate) fn ocr_card(&mut self, ctx: &egui::Context, bottom_inset: f32) {
        let Some(run) = self.ocr.as_ref() else { return };
        let done = run.done.load(Ordering::Relaxed).min(run.total);
        let total = run.total.max(1);
        let screen = ctx.content_rect();
        let width = (screen.width() - 32.0).min(420.0);
        let pos = egui::pos2(screen.center().x - width / 2.0, screen.bottom() - bottom_inset - 150.0);
        let mut cancel = false;
        egui::Area::new(egui::Id::unique("pdf-ocr-card")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            egui::Frame::new()
                .fill(egui::Color32::from_rgba_unmultiplied(30, 33, 36, 240))
                .corner_radius(14)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(width - 28.0);
                    let white = egui::Color32::WHITE;
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(white));
                        let page = (done + 1).min(total);
                        ui.label(egui::RichText::new(format!("Recognizing text… page {page} of {total}")).color(white).size(15.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new(egui::RichText::new("Cancel").color(white)).min_size(egui::vec2(72.0, 36.0))).clicked() {
                                cancel = true;
                            }
                        });
                    });
                    ui.add(egui::ProgressBar::new(done as f32 / total as f32).desired_height(6.0));
                });
        });
        if cancel {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }
}
