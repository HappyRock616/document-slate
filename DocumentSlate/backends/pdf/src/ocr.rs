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

use pdfcraft_engine::ocr::{self, EngineChoice, Ocr, OcrGuard, OcrJob, OcrPage, OcrSettings, PlacedWord};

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
        let mut pages = result.pages.clone();
        for p in &mut pages {
            drop_doubles(&mut p.words);
            by_rows(&mut p.words);
        }
        let words = self.session.apply_ocr_checked(self.id, &pages, &result.guard).map_err(PdfError::Other)?;
        self.snapshot = None;
        let pages_read = result.pages.iter().filter(|p| !p.words.is_empty()).count();
        Ok(OcrSummary { words, pages_read, pages_skipped: result.pages.len() - pages_read })
    }
}

/// Two words are one word read twice when their boxes overlap by at least half the smaller
/// one's height and most of its width, are about as wide, and share most of their letters. Words
/// of neighboring lines in small print overlap too (the recogniser's boxes are generous), but
/// by less height, or with other widths and letters.
const SAME_HEIGHT: f64 = 0.5;
const SAME_WIDTH: f64 = 0.8;
const WIDTH_RATIO: f64 = 0.7;
const SAME_LETTERS: f64 = 0.55;

/// The recogniser sometimes finds a line twice (a slanted heading: once whole, once in a box
/// that sits a little off) and reads the same words twice, one copy garbled. Of two upright
/// words that cover much the same spot, the odder-looking one goes.
fn drop_doubles(words: &mut Vec<PlacedWord>) {
    let upright = |w: &PlacedWord| w.up[1] > 0.0 && w.up[0].abs() <= 0.3 * w.up[1] && w.across[0] > 0.0 && w.across[1].abs() <= 0.3 * w.across[0];
    let bx = |w: &PlacedWord| [w.origin[0], w.origin[1], w.origin[0] + w.across[0], w.origin[1] + w.up[1]];
    let mut gone = vec![false; words.len()];
    for i in 0..words.len() {
        for j in i + 1..words.len() {
            if gone[i] || gone[j] || !upright(&words[i]) || !upright(&words[j]) {
                continue;
            }
            let (a, b) = (bx(&words[i]), bx(&words[j]));
            let ox = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
            let oy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
            let (wa, wb, ha, hb) = (a[2] - a[0], b[2] - b[0], a[3] - a[1], b[3] - b[1]);
            if wa <= 0.0 || wb <= 0.0 || ha <= 0.0 || hb <= 0.0 {
                continue;
            }
            if oy >= SAME_HEIGHT * ha.min(hb)
                && ox >= SAME_WIDTH * wa.min(wb)
                && wa.min(wb) >= WIDTH_RATIO * wa.max(wb)
                && shared_letters(&words[i].text, &words[j].text) >= SAME_LETTERS
            {
                // The odder one goes; on a tie the shorter one (a word read in part), then the later one.
                let rank = |w: &PlacedWord| (oddness(&w.text), std::cmp::Reverse(w.text.chars().filter(|c| c.is_alphanumeric()).count()));
                if rank(&words[i]) > rank(&words[j]) {
                    gone[i] = true;
                } else {
                    gone[j] = true;
                }
            }
        }
    }
    let mut k = 0;
    words.retain(|_| {
        k += 1;
        !gone[k - 1]
    });
}

/// The share of letters two words have in common (case ignored), of the longer one.
fn shared_letters(a: &str, b: &str) -> f64 {
    let letters = |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let (a, mut b) = (letters(a), letters(b));
    let longer = a.len().max(b.len());
    if longer == 0 {
        return 0.0;
    }
    let mut common = 0;
    for c in a {
        if let Some(k) = b.iter().position(|&d| d == c) {
            b.swap_remove(k);
            common += 1;
        }
    }
    common as f64 / longer as f64
}

/// How garbled a word looks: a capital right after a small letter inside it ("rNNUAI"), a
/// letter doubled that English rarely doubles ("BUUDGET"), a Q without a U after it.
fn oddness(word: &str) -> u32 {
    let c: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    let mut odd = 0;
    for p in c.windows(2) {
        if p[0].is_lowercase() && p[1].is_uppercase() {
            odd += 2;
        }
        if p[0].eq_ignore_ascii_case(&p[1]) && "aehijkquvwxy".contains(p[0].to_ascii_lowercase()) {
            odd += 1;
        }
    }
    odd + c.iter().enumerate().filter(|(i, q)| q.eq_ignore_ascii_case(&'q') && !c.get(i + 1).is_some_and(|u| u.eq_ignore_ascii_case(&'u'))).count() as u32
}

/// Fix the order of a page's lines where the recogniser got it wrong: it finds lines on its own
/// and can cut a slightly slanted line in two, listing its right half first. The text layer
/// keeps the order it is given, so selecting along such a line would jump. The left half of a
/// line cut in two, listed right after its right half, moves in front of it. The lines
/// themselves (runs of words, as the recogniser listed them) stay whole: rows on a slanted page
/// run into each other, so sorting single words by rows would mix neighboring lines.
fn by_rows(words: &mut Vec<PlacedWord>) {
    let upright = |w: &PlacedWord| w.up[1] > 0.0 && w.up[0].abs() <= 0.3 * w.up[1] && w.across[0] > 0.0;
    if words.len() < 2 || !words.iter().all(upright) {
        return;
    }
    let mid = |w: &PlacedWord| w.origin[1] + w.up[1] / 2.0;
    let level = |a: &PlacedWord, b: &PlacedWord| (mid(a) - mid(b)).abs() <= 0.5 * a.up[1].min(b.up[1]);
    // The recogniser's lines: words that follow each other to the right on one level.
    let mut lines: Vec<Vec<PlacedWord>> = Vec::new();
    for w in words.drain(..) {
        match lines.last_mut() {
            Some(line) if line.last().is_some_and(|p| w.origin[0] > p.origin[0] && level(p, &w)) => line.push(w),
            _ => lines.push(vec![w]),
        }
    }
    // The left half of a cut line comes right after its right half: level with it where they
    // meet, ending just before it starts (a word gap or a little more apart, not a column away).
    let mut i = 1;
    while i < lines.len() {
        let (before, line) = (&lines[i - 1], &lines[i]);
        let (Some(first), Some(last)) = (before.first(), line.last()) else { break };
        let h = first.up[1].min(last.up[1]);
        let gap = first.origin[0] - (last.origin[0] + last.across[0]);
        if (-0.5 * h..=3.0 * h).contains(&gap) && level(first, last) {
            lines.swap(i - 1, i);
            i += 2;
        } else {
            i += 1;
        }
    }
    words.extend(lines.into_iter().flatten());
}

#[cfg(test)]
mod row_tests {
    use super::*;

    fn word(text: &str, x: f64, y: f64) -> PlacedWord {
        PlacedWord { text: text.into(), origin: [x, y], across: [40.0, 0.0], up: [0.0, 12.0], confidence: None, source: String::new() }
    }

    #[test]
    fn a_slanted_line_split_in_two_reads_left_to_right() {
        // The right half of a line (a little higher: the page was slanted) came first, then its
        // left half, then the next line.
        let mut words = vec![word("BUDGET", 160.0, 603.0), word("PLAN", 210.0, 604.0), word("ANNUAL", 100.0, 600.0), word("Next", 100.0, 570.0)];
        by_rows(&mut words);
        let order: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(order, ["ANNUAL", "BUDGET", "PLAN", "Next"]);
    }

    #[test]
    fn a_line_read_twice_keeps_its_better_copy() {
        // A heading found twice: a garbled copy a little higher and taller, and the clean one.
        let mut words = vec![word("rNNUAI", 132.0, 405.0), word("BUUDGET", 190.0, 402.0), word("SUMMARY", 262.0, 402.0)];
        let wide = [48.0, 64.0, 70.0];
        for (w, x) in words.iter_mut().zip(wide) {
            w.up = [0.0, 14.0];
            w.across = [x, 0.0];
        }
        words.push(word("ANNUAL", 122.0, 400.0));
        words.push(word("BUDGET", 190.0, 400.0));
        words[3].across = [60.0, 0.0];
        words[4].across = [62.0, 0.0];
        drop_doubles(&mut words);
        by_rows(&mut words);
        let order: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(order, ["ANNUAL", "BUDGET", "SUMMARY"]);
        // A word read in part as well as whole keeps the whole reading.
        let mut part = vec![word("ARDEN", 105.0, 300.0), word("GARDEN", 100.0, 300.0)];
        part[1].across = [46.0, 0.0];
        drop_doubles(&mut part);
        assert_eq!(part.len(), 1);
        assert_eq!(part[0].text, "GARDEN");
        // Neighbors on a line are not doubles, nor are words of two close lines of small print.
        let mut line = vec![word("one", 100.0, 500.0), word("two", 141.0, 500.0)];
        drop_doubles(&mut line);
        assert_eq!(line.len(), 2);
        let mut close = vec![word("AND", 100.0, 500.0), word("PROVIDED", 100.0, 496.0)];
        close[1].across = [44.0, 0.0];
        drop_doubles(&mut close);
        assert_eq!(close.len(), 2);
    }

    #[test]
    fn neighboring_slanted_lines_are_not_mixed() {
        // Two lines rising to the right, close together: each keeps its words in order.
        let mut words: Vec<PlacedWord> =
            [("a1", 100.0, 700.0), ("a2", 150.0, 704.0), ("a3", 200.0, 708.0), ("b1", 100.0, 688.0), ("b2", 150.0, 692.0), ("b3", 200.0, 696.0)]
                .iter()
                .map(|&(t, x, y)| word(t, x, y))
                .collect();
        by_rows(&mut words);
        let order: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(order, ["a1", "a2", "a3", "b1", "b2", "b3"]);
    }

    #[test]
    fn turned_words_keep_their_order() {
        let mut words = vec![word("b", 100.0, 600.0), word("a", 100.0, 700.0)];
        words[0].up = [-12.0, 0.0];
        by_rows(&mut words);
        assert_eq!(words[0].text, "b");
    }
}
