//! A scanned business card, read for a contact card: its text as lines (top to bottom, with
//! their size, so the name can be told from the small print), a picture to look for a barcode
//! in, and a small photo of the card for the contact.
//!
//! Turning the lines into a name, phone numbers and so on is the app's job (`vcard.rs`); this
//! only reads the page.

use craft_image_codecs::{ChannelLayout, EncodeOptions, Format, Image};
use pdfcraft_export::Block;

use crate::scan::ScannedPage;
use crate::scan_export::{without_marks, without_repeats};
use crate::{PdfDoc, PdfError};

/// Resolution the card is drawn at to look for a barcode (dots per inch): a small QR code on a
/// card needs a few pixels per module.
pub const BARCODE_DPI: f32 = 300.0;
/// Width of the contact photo in pixels (contacts apps show it small).
const PHOTO_WIDTH: f32 = 480.0;
/// JPEG quality of the contact photo.
const PHOTO_QUALITY: u8 = 80;
/// Words further apart than this many line heights are in different columns.
const COLUMN_GAP: f64 = 2.5;

/// One line of text on the card.
#[derive(Clone, Debug, PartialEq)]
pub struct CardLine {
    pub text: String,
    /// Font size in points (the biggest word's).
    pub size: f64,
    /// Distance from the top of the card, in points.
    pub top: f64,
    /// Distance from the left of the card, in points.
    pub left: f64,
    /// The line's box from the card's top left corner, in points: [left, top, right, bottom].
    pub rect: [f64; 4],
    pub bold: bool,
}

/// What a card page gives a contact card.
pub struct CardPage {
    /// Lines top to bottom (left to right on one line).
    pub lines: Vec<CardLine>,
    /// The card drawn at [`BARCODE_DPI`]: width, height, RGBA.
    pub picture: (u32, u32, Vec<u8>),
    /// A small JPEG of the card for the contact's photo.
    pub photo_jpeg: Vec<u8>,
}

/// Read one scanned page (a one-page PDF with its text layer, after text recognition).
pub fn read_card(page: &ScannedPage) -> Result<CardPage, PdfError> {
    let mut doc = PdfDoc::open_bytes(page.pdf.clone(), None)?;
    let exported = doc.doc()?.export_pages();
    let first = exported.into_iter().next().ok_or_else(|| PdfError::Other("the card page is empty".into()))?;
    let lines = card_lines(without_marks(without_repeats(first.blocks)), first.height);

    let width_pt = page.width_pt.max(1.0) as f32;
    let big = doc.render_page(0, BARCODE_DPI / 72.0)?;
    let small = doc.render_page(0, (PHOTO_WIDTH / width_pt).min(BARCODE_DPI / 72.0))?;
    let rgb: Vec<u8> = small.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let img = Image::from_u8(small.width, small.height, ChannelLayout::Rgb, rgb).map_err(|e| PdfError::Other(format!("couldn't make the card photo: {e}")))?;
    let photo_jpeg = craft_image_codecs::encode(&img, Format::Jpeg, &EncodeOptions { jpeg_quality: PHOTO_QUALITY, ..Default::default() })
        .map_err(|e| PdfError::Other(format!("couldn't make the card photo: {e}")))?;
    Ok(CardPage { lines, picture: (big.width, big.height, big.rgba), photo_jpeg })
}

/// Words into lines: a word belongs to the line whose first word it sits beside (about the
/// same height, centered at about the same height: a tall smudge read off a logo or a barcode
/// doesn't pull lines together); on a line, a wide gap starts a new column (a card often has the
/// name on the left and the phone numbers on the right). `page_h` turns the y-up page into
/// distances from the top.
pub fn card_lines(blocks: Vec<Block>, page_h: f64) -> Vec<CardLine> {
    let mut words: Vec<Block> = blocks.into_iter().filter(|b| !b.text.trim().is_empty()).collect();
    // Top first (y up: the biggest top edge).
    words.sort_by(|a, b| b.rect[3].total_cmp(&a.rect[3]));
    let mut rows: Vec<Vec<Block>> = Vec::new();
    for w in words {
        let h = (w.rect[3] - w.rect[1]).max(0.1);
        let mid = (w.rect[1] + w.rect[3]) / 2.0;
        let fits = |row: &Vec<Block>| {
            let seed = &row[0];
            let sh = (seed.rect[3] - seed.rect[1]).max(0.1);
            let smid = (seed.rect[1] + seed.rect[3]) / 2.0;
            (mid - smid).abs() <= 0.35 * sh && (0.5..=2.0).contains(&(h / sh))
        };
        match rows.iter_mut().rev().take(6).find(|r| fits(r)) {
            Some(row) => row.push(w),
            None => rows.push(vec![w]),
        }
    }
    let mut lines = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        let height = row.iter().map(|b| b.rect[3] - b.rect[1]).fold(0.0, f64::max).max(0.1);
        let mut piece: Vec<&Block> = Vec::new();
        for b in &row {
            if piece.last().is_some_and(|prev| b.rect[0] - prev.rect[2] > COLUMN_GAP * height) {
                lines.push(line_of(&piece, page_h));
                piece.clear();
            }
            piece.push(b);
        }
        if !piece.is_empty() {
            lines.push(line_of(&piece, page_h));
        }
    }
    lines
}

fn line_of(words: &[&Block], page_h: f64) -> CardLine {
    let mut text = String::new();
    for (i, w) in words.iter().enumerate() {
        let touching = i > 0 && !w.space_around[0] && !words[i - 1].space_around[1] && w.rect[0] - words[i - 1].rect[2] < 0.15 * (w.rect[3] - w.rect[1]);
        if i > 0 && !touching {
            text.push(' ');
        }
        text.push_str(w.text.trim());
    }
    let top = words.iter().map(|w| w.rect[3]).fold(f64::MIN, f64::max);
    let bottom = words.iter().map(|w| w.rect[1]).fold(f64::MAX, f64::min);
    let left = words.iter().map(|w| w.rect[0]).fold(f64::MAX, f64::min);
    let right = words.iter().map(|w| w.rect[2]).fold(f64::MIN, f64::max);
    CardLine {
        text,
        size: words.iter().map(|w| w.size).fold(0.0, f64::max),
        top: (page_h - top).max(0.0),
        left,
        rect: [left, (page_h - top).max(0.0), right, (page_h - bottom).max(0.0)],
        bold: words.iter().any(|w| w.bold),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, x: f64, y: f64, size: f64) -> Block {
        Block {
            text: text.into(),
            rect: [x, y, x + size * 0.5 * text.len() as f64, y + size],
            size,
            bold: false,
            italic: false,
            color: [0.0; 3],
            rotation: 0.0,
            space_around: [true, true],
        }
    }

    #[test]
    fn words_become_lines_top_to_bottom() {
        let blocks = vec![
            word("Smith", 60.0, 120.0, 16.0),
            word("Alex", 20.0, 121.0, 16.0),
            word("Engineer", 20.0, 100.0, 9.0),
            word("555-0100", 200.0, 100.5, 9.0),
            // A smudge as tall as three lines doesn't join them.
            word("XQZ", 300.0, 95.0, 40.0),
        ];
        let lines = card_lines(blocks, 144.0);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["Alex Smith", "XQZ", "Engineer", "555-0100"]);
        assert_eq!(lines[0].size, 16.0);
        assert!(lines[0].top < lines[1].top);
    }
}
