//! Text recognition (OCR), fully on the device.
//!
//! The engine's own OCR (`pdfcraft-ocr`, the pure-Rust **ocrs** recogniser) reads pages that are
//! pictures (scans, photos) and adds an **invisible text layer** over them: the page looks the
//! same, but its words can now be searched, selected and copied. The scan image is never changed.
//!
//! How the app uses it:
//! 1. Once per run, [`install_models`] with the two model files' bytes (they ship in the APK).
//! 2. [`PdfDoc::ocr_task`] captures what recognition needs. The task is `Send`: run it on a
//!    background thread with [`OcrTask::run`] (one page at a time, cancellable).
//! 3. Back on the UI thread, [`PdfDoc::apply_ocr`] adds the words as ONE undoable step. A result
//!    for a document that changed in the meantime is refused, never half-applied.
//!
//! Pages that already have text are left alone. Nothing leaves the phone.

use pdfcraft_engine::ocr::{self, EngineChoice, Ocr, OcrGuard, OcrJob, OcrPage, OcrSettings};

use crate::{PdfDoc, PdfError};

/// File names of the two models (in the APK's `assets/models/`, or a desktop models folder).
pub const DETECTION_MODEL: &str = ocr::DETECTION_MODEL;
pub const RECOGNITION_MODEL: &str = ocr::RECOGNITION_MODEL;

/// The settings every job uses: the ocrs engine only (no external programs), pages that already
/// have text skipped, 300 dpi (a scan is read at its own resolution when that is lower).
fn settings() -> OcrSettings {
    OcrSettings { engine: EngineChoice::Ocrs, skip_text_pages: true, ..OcrSettings::default() }
}

/// Whether a recogniser is loaded (by [`install_models`], or found on disk on a desktop).
pub fn models_ready() -> bool {
    ocr::recognizers(&settings()).is_ok()
}

/// Load the recogniser from the two model files' contents. The engine checks each file's
/// SHA-256, so a wrong or damaged file is refused. Takes a moment: call it off the UI thread.
pub fn install_models(detection: Vec<u8>, recognition: Vec<u8>) -> Result<(), PdfError> {
    let ocr = Ocr::from_bytes(detection, recognition).map_err(|e| PdfError::Other(format!("text recognition models: {e}")))?;
    ocr::install(ocr);
    Ok(())
}

/// Recognition work for one document, detached from it (safe to move to another thread).
pub struct OcrTask {
    job: OcrJob,
}

/// What a finished [`OcrTask`] found.
pub struct OcrResult {
    pages: Vec<OcrPage>,
    guard: OcrGuard,
    /// Stopped early (cancelled): only the pages read so far are in here.
    pub cancelled: bool,
}

/// A short account of an applied result, for the message the user sees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OcrSummary {
    /// Words added to the document.
    pub words: usize,
    /// Pages that got words.
    pub pages_read: usize,
    /// Pages left alone (they already had text, or couldn't be read).
    pub pages_skipped: usize,
}

impl OcrTask {
    /// How many pages the task will look at.
    pub fn pages(&self) -> usize {
        self.job.pages.len()
    }

    /// Read the pages. `progress(done, total)` is called before each page; return `false` to
    /// stop early (the pages read so far are kept). Fails when the models aren't installed.
    pub fn run(self, mut progress: impl FnMut(usize, usize) -> bool) -> Result<OcrResult, PdfError> {
        let recognizers = ocr::recognizers(&self.job.settings).map_err(PdfError::Other)?;
        let guard = self.job.guard.clone();
        let total = self.job.pages.len();
        let mut stopped = false;
        let pages = self.job.run(&recognizers, |done, all| {
            let go = progress(done, all);
            if !go && done < total {
                stopped = true;
            }
            go
        });
        Ok(OcrResult { pages, guard, cancelled: stopped })
    }
}

impl OcrResult {
    /// Words found, over all pages.
    pub fn words(&self) -> usize {
        self.pages.iter().map(|p| p.words.len()).sum()
    }

    /// All recognised text, page by page (for tests and a quick look).
    pub fn text(&self) -> String {
        self.pages.iter().map(OcrPage::text).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
    }
}

impl PdfDoc {
    /// Capture what recognising every page needs. `None` when the document is closed.
    pub fn ocr_task(&self) -> Option<OcrTask> {
        self.session.ocr_job(self.id, &[], settings()).map(|job| OcrTask { job })
    }

    /// Whether page `page` (0-based) already has its own text.
    pub fn page_has_text(&self, page: usize) -> bool {
        self.session.ocr_job(self.id, &[page], settings()).is_some_and(|j| j.has_text())
    }

    /// Whether any page already has its own text. Pages with text are skipped anyway; this lets
    /// the app say "this PDF already has text" without running anything.
    pub fn all_pages_have_text(&self) -> bool {
        let Some(task) = self.ocr_task() else { return true };
        let n = task.pages();
        let all: Vec<usize> = (0..n).collect();
        all.iter().all(|&p| self.session.ocr_job(self.id, &[p], settings()).is_some_and(|j| j.has_text()))
    }

    /// Add what `result` found as one undoable step ("Recognize text"). Refused, with the
    /// reason, if the document was edited, saved or closed since the task was made.
    pub fn apply_ocr(&mut self, result: &OcrResult) -> Result<OcrSummary, PdfError> {
        let words = self.session.apply_ocr_checked(self.id, &result.pages, &result.guard).map_err(PdfError::Other)?;
        self.snapshot = None;
        let pages_read = result.pages.iter().filter(|p| !p.words.is_empty()).count();
        Ok(OcrSummary { words, pages_read, pages_skipped: result.pages.len() - pages_read })
    }
}
