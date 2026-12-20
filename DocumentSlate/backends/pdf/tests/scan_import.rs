//! Saved PDFs brought into the scanner: text pages kept, picture-only pages cleaned.

mod common;

use slate_pdf::scan::{scan_pdf, scan_photo, ScanOptions};
use slate_pdf::PdfDoc;

/// A picture-only page: a light-gray "photo" (no sheet edges to find, so it is kept whole).
fn picture_page() -> Vec<u8> {
    let png = common::make_png(400, 520, [214, 210, 200, 255]);
    scan_photo("old-scan.png", &png, &ScanOptions { look: slate_pdf::scan::ScanLook::Photo, ..ScanOptions::default() })
        .unwrap()
        .pdf
}

#[test]
fn text_pages_are_kept_and_picture_pages_cleaned() {
    let text = common::make_pdf(&["Hello scanner"], false);
    let mixed = PdfDoc::merge(&[("text.pdf".into(), text), ("pic.pdf".into(), picture_page())]).unwrap();
    let mut calls = Vec::new();
    let opts = ScanOptions { background: [250, 240, 200], ..ScanOptions::default() };
    let pages = scan_pdf("mixed.pdf", &mixed, &opts, |d, t| calls.push((d, t))).unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(calls, vec![(1, 2), (2, 2)]);

    // Page 1 had text: copied unchanged, still Letter, text still there.
    assert_eq!(pages[0].size_name, "Original");
    assert!((pages[0].width_pt - 612.0).abs() < 0.5 && (pages[0].height_pt - 792.0).abs() < 0.5);
    let kept = PdfDoc::open_bytes(pages[0].pdf.clone(), None).unwrap();
    assert!(kept.page_has_text(0));

    // Page 2 was a picture: rebuilt, paper turned into the chosen background.
    assert_ne!(pages[1].size_name, "Original");
    let mut cleaned = PdfDoc::open_bytes(pages[1].pdf.clone(), None).unwrap();
    assert!(!cleaned.page_has_text(0));
    let snap = cleaned.render_page(0, 0.5).unwrap();
    let px = &snap.rgba[(10 * snap.width as usize + 10) * 4..][..3];
    assert!(px.iter().zip([250u8, 240, 200]).all(|(a, b)| (i32::from(*a) - i32::from(b)).abs() <= 8), "{px:?}");
}

#[test]
fn a_broken_pdf_is_an_error() {
    assert!(scan_pdf("x.pdf", b"not a pdf", &ScanOptions::default(), |_, _| {}).is_err());
}
