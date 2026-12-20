//! Scanned pages to Word, PowerPoint, HTML, RTF or Markdown, with the engine's own writers.
//!
//! A scanned page is one picture of the whole sheet with the recognized words as an invisible
//! text layer. Exported as it is, the words would sit on top of a picture of the same words. So,
//! for each scanned page, before the engine's writers run:
//! - the recognized words become the page's text (editable);
//! - the scan picture is redrawn with the words' areas painted in the paper color, and only what
//!   is left (a logo, a photo, a signature, handwriting, a drawing) is kept, cropped, as pictures
//!   in their places;
//! - a word the recognizer reported twice (a piece of a word inside the whole word) is dropped.
//!
//! Pages that already had text (kept as they were from an imported PDF) are exported as they are.

use std::sync::Arc;

use craft_image_codecs::{ChannelLayout, EncodeOptions, Format, Image};
pub use pdfcraft_engine::compare::OfficeFormat;
use pdfcraft_export::{Block, Page};

use crate::scan::{pages_to_pdf, ScannedPage, ORIGINAL};
use crate::{PdfDoc, PdfError};

/// Resolution the scan pictures are redrawn at for cropping (dots per inch).
const DPI: f32 = 150.0;
/// Cells (pixels at [`DPI`]) the picture is cut into to find what is left after the words.
const CELL: usize = 6;
/// A color this far (sum of the three channel differences) from the paper is ink.
const INK: i32 = 60;
/// Pieces smaller than this share of the page are specks, not pictures.
const MIN_SHARE: f64 = 0.0015;

/// Write the pages in `format`. `title` names the document (Word, HTML, RTF, PowerPoint).
pub fn export_scan(pages: &[ScannedPage], format: OfficeFormat, title: &str) -> Result<Vec<u8>, PdfError> {
    let pdf = pages_to_pdf(pages)?;
    let mut doc = PdfDoc::open_bytes(pdf, None)?;
    let mut out = doc.doc()?.export_pages();
    for (i, page) in out.iter_mut().enumerate() {
        page.blocks = without_repeats(std::mem::take(&mut page.blocks));
        let scanned = pages.get(i).is_some_and(|p| p.size_name != ORIGINAL);
        if scanned && covers_page(page) {
            // Lone letters read off a drawing, a logo or a signature stay part of the picture.
            page.blocks = without_marks(std::mem::take(&mut page.blocks));
            let snap = doc.render_page(i, DPI / 72.0)?;
            let rgb: Vec<u8> = snap.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            let (w, h) = (snap.width as usize, snap.height as usize);
            even_lines(&mut page.blocks);
            ink_colors(page, &rgb, w, h);
            let (images, paper) = pictures_left(page, &rgb, w, h)?;
            page.images = images;
            // A colored paper (the scanner's background setting) stays the page color.
            if paper.iter().any(|&c| c < 245) {
                page.background = Some(paper.map(|c| f64::from(c) / 255.0));
            }
        }
    }
    let bytes = match format {
        OfficeFormat::Docx => pdfcraft_export::docx(&out, title),
        OfficeFormat::Pptx => pdfcraft_export::pptx(&out, title),
        OfficeFormat::Html => pdfcraft_export::html(&out, title).into_bytes(),
        OfficeFormat::HtmlSimple => pdfcraft_export::html_simple(&out, title).into_bytes(),
        OfficeFormat::Rtf => pdfcraft_export::rtf_with_title(&out, title).into_bytes(),
        OfficeFormat::Markdown => pdfcraft_export::markdown(&out).into_bytes(),
    };
    Ok(bytes)
}

/// Whether one of the page's pictures is the scan itself (covers most of the page).
fn covers_page(page: &Page) -> bool {
    let area = page.width * page.height;
    area > 0.0 && page.images.iter().any(|im| (im.rect[2] - im.rect[0]) * (im.rect[3] - im.rect[1]) >= 0.85 * area)
}

/// Words the recognizer read twice, from overlapping pieces of the page: a word lying mostly
/// inside another and part of it is dropped ("eport" inside "Report"); two overlapping halves are
/// joined ("number" + "umbers." = "numbers.").
pub(crate) fn without_repeats(blocks: Vec<Block>) -> Vec<Block> {
    let blocks = joined_halves(blocks);
    let area = |r: &[f64; 4]| ((r[2] - r[0]) * (r[3] - r[1])).max(0.0);
    let overlap = |a: &[f64; 4], b: &[f64; 4]| area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]) * f64::from(u8::from(a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3])));
    let mut keep = vec![true; blocks.len()];
    for (i, a) in blocks.iter().enumerate() {
        for (j, b) in blocks.iter().enumerate() {
            if i == j || !keep[j] || area(&a.rect) <= 0.0 {
                continue;
            }
            let inside = overlap(&a.rect, &b.rect) >= 0.6 * area(&a.rect);
            let part = b.text.to_lowercase().contains(&a.text.to_lowercase());
            let smaller = a.text.chars().count() < b.text.chars().count() || (a.text == b.text && i > j);
            if inside && part && smaller {
                keep[i] = false;
                break;
            }
        }
    }
    blocks.into_iter().zip(keep).filter_map(|(b, k)| k.then_some(b)).collect()
}

/// Drop "words" of one or two characters with no other word near them on their line: the
/// recognizer reading a shape (a logo, a scribble) as a letter. They aren't painted out, so the
/// shape stays as a picture.
pub(crate) fn without_marks(blocks: Vec<Block>) -> Vec<Block> {
    let lone = |i: usize| {
        let a = &blocks[i];
        if a.text.trim().chars().count() > 2 || a.text.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let h = (a.rect[3] - a.rect[1]).max(1.0);
        !blocks.iter().enumerate().any(|(j, b)| {
            let same_line = a.rect[1] < b.rect[3] && b.rect[1] < a.rect[3];
            let gap = (b.rect[0] - a.rect[2]).max(a.rect[0] - b.rect[2]);
            j != i && b.text.trim().chars().count() > 2 && same_line && gap < 3.0 * h
        })
    };
    let keep: Vec<bool> = (0..blocks.len()).map(|i| !lone(i)).collect();
    blocks.into_iter().zip(keep).filter_map(|(b, k)| k.then_some(b)).collect()
}

/// One size per line: the recognizer sizes each word by its own box (a word with a "y" comes
/// out bigger than one without), which would make a line's words jump in size.
fn even_lines(blocks: &mut [Block]) {
    let n = blocks.len();
    let mut line = vec![usize::MAX; n];
    let mut lines: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        if line[i] != usize::MAX {
            continue;
        }
        line[i] = lines.len();
        let mut members = vec![i];
        let mut k = 0;
        while k < members.len() {
            let a = blocks[members[k]].rect;
            for j in 0..n {
                let b = blocks[j].rect;
                let overlap = a[3].min(b[3]) - a[1].max(b[1]);
                if line[j] == usize::MAX && overlap > 0.5 * (a[3] - a[1]).min(b[3] - b[1]) {
                    line[j] = lines.len();
                    members.push(j);
                }
            }
            k += 1;
        }
        lines.push(members);
    }
    for members in lines {
        let mut sizes: Vec<f64> = members.iter().map(|&i| blocks[i].size).collect();
        sizes.sort_by(|a, b| a.total_cmp(b));
        let median = sizes[sizes.len() / 2];
        for i in members {
            blocks[i].size = median;
        }
    }
}

/// Each word's color: the average of the ink inside its box on the scan (a blue title stays
/// blue; the text layer itself is invisible and has no color of its own).
fn ink_colors(page: &mut Page, rgb: &[u8], w: usize, h: usize) {
    let paper = paper_color(rgb);
    let (sx, sy) = (w as f64 / page.width, h as f64 / page.height);
    let height = page.height;
    for b in &mut page.blocks {
        let r = b.rect;
        let (x0, x1) = (((r[0] * sx).max(0.0) as usize).min(w), ((r[2] * sx).max(0.0) as usize).min(w));
        let (y0, y1) = ((((height - r[3]) * sy).max(0.0) as usize).min(h), (((height - r[1]) * sy).max(0.0) as usize).min(h));
        let mut sum = [0u64; 3];
        let mut count = 0u64;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = &rgb[(y * w + x) * 3..][..3];
                let d: i32 = (0..3).map(|c| (i32::from(p[c]) - i32::from(paper[c])).abs()).sum();
                // Only clearly inked pixels: the letters' edges blend into the paper.
                if d > 3 * INK {
                    (0..3).for_each(|c| sum[c] += u64::from(p[c]));
                    count += 1;
                }
            }
        }
        if count > 0 {
            let c = sum.map(|v| (v as f64 / count as f64) / 255.0);
            // Gray ink (black letters, their thin strokes blended with the paper) is written as
            // black; a real color (a blue heading) is kept.
            let spread = c.iter().cloned().fold(f64::MIN, f64::max) - c.iter().cloned().fold(f64::MAX, f64::min);
            b.color = if spread < 0.15 { [0.0; 3] } else { c };
        }
    }
}

/// Join a word and an overlapping word whose start repeats its end (3 letters or more).
fn joined_halves(mut blocks: Vec<Block>) -> Vec<Block> {
    let mut i = 0;
    while i < blocks.len() {
        let mut joined = false;
        for j in 0..blocks.len() {
            if i == j {
                continue;
            }
            let (a, b) = (&blocks[i], &blocks[j]);
            let same_line = a.rect[1] < b.rect[3] && b.rect[1] < a.rect[3];
            let overlapping = a.rect[0] < b.rect[0] && b.rect[0] < a.rect[2] && a.rect[2] < b.rect[2];
            if !(same_line && overlapping) {
                continue;
            }
            let (ta, tb): (Vec<char>, Vec<char>) = (a.text.chars().collect(), b.text.chars().collect());
            let common = (3..=ta.len().min(tb.len())).rev().find(|&n| ta[ta.len() - n..] == tb[..n]);
            if let Some(n) = common {
                let text: String = ta.iter().chain(tb[n..].iter()).collect();
                let rect = [a.rect[0], a.rect[1].min(b.rect[1]), b.rect[2], a.rect[3].max(b.rect[3])];
                blocks[i].text = text;
                blocks[i].rect = rect;
                blocks.remove(j);
                joined = true;
                break;
            }
        }
        if !joined {
            i += 1;
        }
    }
    blocks
}

/// The scan picture with the words painted out: what is left, cropped into pictures placed on
/// the page (points, y up), and the paper color.
fn pictures_left(page: &Page, rgb: &[u8], w: usize, h: usize) -> Result<(Vec<pdfcraft_export::Image>, [u8; 3]), PdfError> {
    let paper = paper_color(rgb);
    let sx = w as f64 / page.width;
    let sy = h as f64 / page.height;
    // The words painted out in the paper color (their boxes a little larger: the recognizer's
    // boxes are tight), so neither the pieces found below nor the crops hold any text.
    let mut clean = rgb.to_vec();
    for b in &page.blocks {
        let r = b.rect;
        let grow_y = (r[3] - r[1]) * 0.2;
        let grow_x = (r[3] - r[1]) * 0.15;
        let x0 = (((r[0] - grow_x) * sx).max(0.0) as usize).min(w);
        let x1 = (((r[2] + grow_x) * sx).max(0.0) as usize).min(w);
        let y0 = (((page.height - r[3] - grow_y) * sy).max(0.0) as usize).min(h);
        let y1 = (((page.height - r[1] + grow_y) * sy).max(0.0) as usize).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                clean[(y * w + x) * 3..][..3].copy_from_slice(&paper);
            }
        }
    }
    // Ink map. A thin band along the page's edges is left out: the sheet's own edge (a shadow,
    // a line) would otherwise join everything into one page-sized piece.
    let edge = ((w.min(h) as f64) * 0.015) as usize;
    let (cw, ch) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let mut ink = vec![false; cw * ch];
    for y in edge..h.saturating_sub(edge) {
        for x in edge..w.saturating_sub(edge) {
            let p = &clean[(y * w + x) * 3..][..3];
            let d: i32 = (0..3).map(|c| (i32::from(p[c]) - i32::from(paper[c])).abs()).sum();
            if d > INK {
                ink[(y / CELL) * cw + x / CELL] = true;
            }
        }
    }
    // Pieces: ink cells joined across small gaps (2 cells), as boxes.
    let mut seen = vec![false; cw * ch];
    let mut boxes: Vec<[usize; 4]> = Vec::new();
    for start in 0..ink.len() {
        if !ink[start] || seen[start] {
            continue;
        }
        let mut bx = [start % cw, start / cw, start % cw, start / cw];
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(c) = stack.pop() {
            let (x, y) = ((c % cw) as isize, (c / cw) as isize);
            bx = [bx[0].min(x as usize), bx[1].min(y as usize), bx[2].max(x as usize), bx[3].max(y as usize)];
            for dy in -2..=2isize {
                for dx in -2..=2isize {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= cw as isize || ny >= ch as isize {
                        continue;
                    }
                    let n = ny as usize * cw + nx as usize;
                    if ink[n] && !seen[n] {
                        seen[n] = true;
                        stack.push(n);
                    }
                }
            }
        }
        boxes.push(bx);
    }
    let min_cells = (MIN_SHARE * (cw * ch) as f64).max(4.0);
    let mut images = Vec::new();
    for [cx0, cy0, cx1, cy1] in boxes {
        if (((cx1 - cx0 + 1) * (cy1 - cy0 + 1)) as f64) < min_cells {
            continue;
        }
        // Crop in pixels, with a one-cell margin.
        let x0 = cx0.saturating_sub(1) * CELL;
        let y0 = cy0.saturating_sub(1) * CELL;
        let x1 = ((cx1 + 2) * CELL).min(w);
        let y1 = ((cy1 + 2) * CELL).min(h);
        let (pw, ph) = (x1 - x0, y1 - y0);
        let mut crop = Vec::with_capacity(pw * ph * 3);
        for y in y0..y1 {
            crop.extend_from_slice(&clean[(y * w + x0) * 3..(y * w + x1) * 3]);
        }
        let img = Image::from_u8(pw as u32, ph as u32, ChannelLayout::Rgb, crop).map_err(|e| PdfError::Other(format!("couldn't keep a picture: {e}")))?;
        let bytes = craft_image_codecs::encode(&img, Format::Jpeg, &EncodeOptions { jpeg_quality: 88, ..Default::default() })
            .map_err(|e| PdfError::Other(format!("couldn't keep a picture: {e}")))?;
        let rect = [x0 as f64 / sx, page.height - y1 as f64 / sy, x1 as f64 / sx, page.height - y0 as f64 / sy];
        images.push(pdfcraft_export::Image { ext: "jpg", bytes: Arc::from(bytes), rect, size: [rect[2] - rect[0], rect[3] - rect[1]], rotation: 0.0 });
    }
    Ok((images, paper))
}

/// The paper's color: the most common color (in coarse steps) of the picture's border.
fn paper_color(rgb: &[u8]) -> [u8; 3] {
    let mut counts = std::collections::HashMap::new();
    for p in rgb.chunks_exact(3).step_by(7) {
        *counts.entry([p[0] >> 3, p[1] >> 3, p[2] >> 3]).or_insert(0u32) += 1;
    }
    let top = counts.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k).unwrap_or([31, 31, 31]);
    top.map(|c| (c << 3) | 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, rect: [f64; 4]) -> Block {
        Block { text: text.into(), rect, size: 12.0, bold: false, italic: false, color: [0.0; 3], rotation: 0.0, space_around: [false, false] }
    }

    #[test]
    fn a_piece_of_a_word_inside_it_is_dropped() {
        let kept = without_repeats(vec![word("Report", [100.0, 700.0, 200.0, 730.0]), word("eport", [115.0, 701.0, 199.0, 729.0]), word("port", [400.0, 700.0, 450.0, 730.0])]);
        let texts: Vec<_> = kept.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Report", "port"]);
        let kept = without_repeats(vec![word("number", [300.0, 100.0, 360.0, 120.0]), word("umbers.", [306.0, 100.0, 372.0, 120.0])]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "numbers.");
    }

    #[test]
    fn lone_letters_off_a_logo_are_not_text() {
        let kept = without_marks(vec![
            word("C", [40.0, 100.0, 70.0, 130.0]),
            word("I", [300.0, 300.0, 310.0, 330.0]),
            word("Next", [40.0, 500.0, 80.0, 515.0]),
            word("a", [84.0, 500.0, 92.0, 515.0]),
            word("7", [200.0, 200.0, 208.0, 215.0]),
        ]);
        let texts: Vec<_> = kept.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Next", "a", "7"]);
    }

    #[test]
    fn words_are_painted_out_and_a_logo_is_kept() {
        // A 100 x 100 pt page at 1 px per pt: paper, a word at the top, a dark square below.
        let (w, h) = (100usize, 100usize);
        let mut rgb = vec![250u8; w * h * 3];
        let mut paint = |x0: usize, y0: usize, x1: usize, y1: usize| {
            for y in y0..y1 {
                for x in x0..x1 {
                    rgb[(y * w + x) * 3..][..3].copy_from_slice(&[20, 20, 20]);
                }
            }
        };
        paint(10, 10, 60, 18); // the word (y down)
        paint(40, 60, 70, 90); // the logo
        let page = Page { width: 100.0, height: 100.0, blocks: vec![word("Hello", [10.0, 82.0, 60.0, 90.0])], ..Page::default() };
        let (images, paper) = pictures_left(&page, &rgb, w, h).unwrap();
        assert_eq!(paper, [252, 252, 252]);
        assert_eq!(images.len(), 1, "only the logo is left");
        let r = images[0].rect;
        assert!(r[0] <= 40.0 && r[2] >= 70.0 && r[1] <= 10.0 && r[3] >= 40.0, "{r:?}");
    }
}
