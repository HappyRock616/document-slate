//! Document scanner: turn camera photos into a clean PDF, fully on the device.
//!
//! For each photo:
//! 1. **Upright**: the photo becomes a one-page PDF at one point per pixel (the engine applies the
//!    camera's EXIF rotation), and is rendered back to pixels.
//! 2. **Find the page**: the sheet is told apart from what it lies on, shadows included, and its
//!    four corners fitted (`scan_detect`); the engine's edge finder (`camera_edges`) is the
//!    fallback. When neither is sure, the whole photo is kept.
//! 3. **Straighten** ("parallax"/keystone correction): the four corners are warped to a rectangle
//!    (`camera::warp`). The warp is also the crop.
//! 4. **Clean up**: the light on the paper is measured and divided out so the paper turns white
//!    whatever the shadows and lamp color, ink made solid, specks dropped (`scan_clean`), in
//!    color, gray or black and white.
//! 5. **Solid background**: paper-colored pixels become one solid color (the user's default).
//! 6. **Page size**: the sheet's real shape (the camera's tilt taken out) is matched to a common
//!    size (Letter, Legal, A4, A5, envelopes, business cards, receipts). A photo has no absolute
//!    scale, so only the shape counts: sizes with the same shape (A4, A5, C5, C6) can't be told apart and the most
//!    common one is chosen; the user can change it.
//! 7. **PDF**: one page per photo, JPEG (PNG for black and white), at about 200 dpi.
//!
//! Saved PDFs can come in too ([`scan_pdf`]): pages that already have text are kept exactly as
//! they are; picture-only pages (an old scan) are rendered and go through steps 4-7 (they are
//! flat already, so there is no edge finding).
//!
//! Text recognition (OCR) is a separate step on the finished PDF (see the `ocr` module).

use std::sync::Arc;

use craft_image_codecs::{ChannelLayout, EncodeOptions, Format, Image};
use pdfcraft_engine::{ImageResolution, camera, camera_edges};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest};

use crate::PdfError;
use crate::scan_clean::{self, Shadows, Tone};
use crate::scan_detect;

/// How a scanned page looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanLook {
    /// Cleaned up, colors kept.
    #[default]
    Color,
    /// Cleaned up, shades of gray.
    Gray,
    /// Black ink on the background color only.
    BlackWhite,
    /// The straightened photo, not cleaned up (no solid background either).
    Photo,
}

impl ScanLook {
    pub const ALL: [ScanLook; 4] = [ScanLook::Color, ScanLook::Gray, ScanLook::BlackWhite, ScanLook::Photo];
    pub fn label(self) -> &'static str {
        match self {
            ScanLook::Color => "Color",
            ScanLook::Gray => "Gray",
            ScanLook::BlackWhite => "Black & white",
            ScanLook::Photo => "Photo",
        }
    }
}

/// A page size the scanner can snap to. Sizes are portrait, in points (1/72 inch).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    pub name: &'static str,
    pub width: f64,
    pub height: f64,
}

const MM: f64 = 72.0 / 25.4;

/// The sizes, in the order they are offered. When several share a shape, the first wins.
pub const SIZES: [PageSize; 11] = [
    PageSize { name: "Letter", width: 612.0, height: 792.0 },
    PageSize { name: "A4", width: 210.0 * MM, height: 297.0 * MM },
    PageSize { name: "Legal", width: 612.0, height: 1008.0 },
    PageSize { name: "A5", width: 148.0 * MM, height: 210.0 * MM },
    PageSize { name: "Envelope #10", width: 297.0, height: 684.0 },
    PageSize { name: "Envelope DL", width: 110.0 * MM, height: 220.0 * MM },
    PageSize { name: "Envelope C5", width: 162.0 * MM, height: 229.0 * MM },
    PageSize { name: "Envelope C6", width: 114.0 * MM, height: 162.0 * MM },
    PageSize { name: "Business card (US)", width: 144.0, height: 252.0 },
    PageSize { name: "Business card (EU)", width: 55.0 * MM, height: 85.0 * MM },
    PageSize { name: "ID card", width: 53.98 * MM, height: 85.6 * MM },
];

/// Receipt paper widths are 80 mm (most) or 58 mm; the length is whatever was photographed.
const RECEIPT_WIDTH: f64 = 80.0 * MM;
/// Shapes this much longer than wide are receipts.
const RECEIPT_FROM: f64 = 2.6;
/// How close (relative) a shape must be to a size's to snap to it.
const SNAP: f64 = 0.05;
/// Resolution of the pages written, dots per inch (sharp enough for OCR and printing).
const OUT_DPI: f64 = 200.0;
/// Small pages (cards, receipts: the longer side at most [`SMALL_PAGE`] points) are written at
/// this resolution instead: their print is tiny.
const SMALL_DPI: f64 = 400.0;
const SMALL_PAGE: f64 = 6.0 * 72.0;
/// The most pixels a photo is read with (a 12 MP phone photo is well under this).
const MAX_PIXELS: f64 = 24_000_000.0;
/// The pixels of a photo's preview, and the longest PDF that gets one.
const PREVIEW_PIXELS: f64 = 1_300_000.0;
const PREVIEW_PAGES: usize = 60;
/// JPEG quality of the pages.
const QUALITY: u8 = 82;

/// What size a page ends up as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SizeChoice {
    /// Snap to the nearest common size by shape; keep the photo's shape if none is close.
    Auto,
    /// This size (turned to match the page's orientation).
    Fixed(PageSize),
    /// The photo's own shape, at 200 dpi.
    AsShot,
}

/// `ScannedPage::size_name` of an imported PDF page that had text and was kept unchanged.
pub const ORIGINAL: &str = "Original";

/// `ScannedPage::size_name` of a page of [`preview`]: only to look at, never saved.
pub const PREVIEW: &str = "Preview";

/// Scanner settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanOptions {
    pub look: ScanLook,
    /// Clean-up strength, 0…100 (for black and white: higher keeps fainter strokes black).
    pub level: u8,
    /// The solid background color, RGB.
    pub background: [u8; 3],
    pub size: SizeChoice,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions { look: ScanLook::Color, level: 70, background: [255, 255, 255], size: SizeChoice::Auto }
    }
}

/// One processed photo.
#[derive(Clone, Debug)]
pub struct ScannedPage {
    /// The page as a one-page PDF.
    pub pdf: Vec<u8>,
    /// The size it was given ("Letter", "Receipt", "As shot"…).
    pub size_name: &'static str,
    /// Page size in points (as placed: landscape pages are wider than tall).
    pub width_pt: f64,
    pub height_pt: f64,
    /// Whether the sheet's edges were found (otherwise the whole photo was kept).
    pub edges_found: bool,
}

/// The common size closest in shape to a `w` × `h` page, if one is close enough; receipts for
/// very long shapes. Returns (name, width, height) in points, oriented like `w` × `h`.
pub fn snap_size(w: f64, h: f64) -> Option<(&'static str, f64, f64)> {
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let (short, long) = (w.min(h), w.max(h));
    let ratio = long / short;
    let orient = |a: f64, b: f64| if w <= h { (a, b) } else { (b, a) };
    if ratio >= RECEIPT_FROM {
        let (pw, ph) = orient(RECEIPT_WIDTH, RECEIPT_WIDTH * ratio);
        return Some(("Receipt", pw, ph));
    }
    let best = SIZES
        .iter()
        .map(|s| (s, ((s.height / s.width) / ratio - 1.0).abs()))
        .filter(|(_, d)| *d <= SNAP)
        // Stable: on a tie the earlier (more common) size wins.
        .fold(None::<(&PageSize, f64)>, |acc, (s, d)| match acc {
            Some((_, best)) if best <= d + 1e-9 => acc,
            _ => Some((s, d)),
        })?;
    let (pw, ph) = orient(best.0.width, best.0.height);
    Some((best.0.name, pw, ph))
}

/// The photo upright (the camera's EXIF rotation applied), as premultiplied RGBA, with its
/// size. Also for tools that want to see what the scanner sees.
pub fn upright_photo(name: &str, photo: &[u8]) -> Result<(Vec<u8>, u32, u32), PdfError> {
    let (_, rgba, w, h) = upright(name, photo, MAX_PIXELS)?;
    Ok((rgba, w, h))
}

/// The photo or PDF as it came, to show while it waits for its turn: a photo becomes one small
/// page, upright and as wide as a Letter page; a PDF gives its own pages (none for a very long one).
pub fn preview(name: &str, bytes: &[u8], pdf: bool) -> Result<Vec<ScannedPage>, PdfError> {
    let page = |pdf, width_pt, height_pt| ScannedPage { pdf, size_name: PREVIEW, width_pt, height_pt, edges_found: true };
    if pdf {
        let doc = crate::PdfDoc::open_named(name, bytes.to_vec(), None)?;
        let sizes = doc.pages();
        if sizes.len() > PREVIEW_PAGES {
            return Err(PdfError::Other("too long to preview".into()));
        }
        return sizes.iter().enumerate().map(|(i, p)| Ok(page(doc.extract_pages(&[i])?, f64::from(p.width), f64::from(p.height)))).collect();
    }
    let (session, rgba, w, h) = upright(name, bytes, PREVIEW_PIXELS)?;
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
    let img = Image::from_u8(w, h, ChannelLayout::Rgb, rgb).map_err(|e| PdfError::Other(format!("couldn't encode the photo: {e}")))?;
    let encoded = craft_image_codecs::encode(&img, Format::Jpeg, &EncodeOptions { jpeg_quality: QUALITY, ..Default::default() })
        .map_err(|e| PdfError::Other(format!("couldn't encode the photo: {e}")))?;
    let dpi = f64::from(w) / 8.5;
    let pdf = session
        .create_from_images_with_resolution(&[("preview.jpg".to_owned(), encoded)], ImageResolution::Dpi(dpi))
        .map_err(|e| PdfError::Other(format!("couldn't show the photo: {e}")))?;
    Ok(vec![page(Arc::unwrap_or_clone(pdf), 612.0, f64::from(h) / dpi * 72.0)])
}

fn upright(name: &str, photo: &[u8], most: f64) -> Result<(pdfcraft_engine::Session, Vec<u8>, u32, u32), PdfError> {
    let mut session = pdfcraft_engine::Session::new();
    session.set_javascript(false);
    // One point per pixel, upright (EXIF rotation applied by the engine).
    let page = session
        .create_from_images_with_resolution(&[(name.to_owned(), photo.to_vec())], ImageResolution::Dpi(72.0))
        .map_err(|e| PdfError::Other(format!("couldn't read the photo: {e}")))?;
    let id = session.open("photo.pdf", None, page.clone(), None).map_err(|e| PdfError::Other(format!("couldn't read the photo: {e}")))?;
    let first = session.get(id).and_then(|d| d.info.pages.first().cloned()).ok_or_else(|| PdfError::Other("couldn't read the photo".into()))?;
    let mut r = PageRenderer::new(page, RenderConfig::default());
    let area = f64::from(first.width.max(1.0)) * f64::from(first.height.max(1.0));
    let scale = (most / area).sqrt().min(1.0) as f32;
    let shot = r.render(RenderRequest { page: 0, scale, ..Default::default() });
    if let Some(e) = shot.error {
        return Err(PdfError::Other(format!("couldn't read the photo: {e}")));
    }
    Ok((session, shot.rgba.to_vec(), shot.width, shot.height))
}

/// Where the sheet is in an upright photo: its corners (top-left, top-right, bottom-right,
/// bottom-left) and its real width / height when known.
pub fn find_sheet(rgba: &[u8], w: u32, h: u32) -> Option<([[f64; 2]; 4], Option<f64>)> {
    if let Some(f) = scan_detect::find_page(rgba, w, h) {
        return Some((f.quad, Some(f.ratio)));
    }
    let quad = camera_edges::detect_document(rgba, w, h)?;
    Some((quad, None))
}

/// Process one photo (JPEG or PNG bytes) into a clean one-page PDF.
pub fn scan_photo(name: &str, photo: &[u8], opts: &ScanOptions) -> Result<ScannedPage, PdfError> {
    let (session, rgba, w, h) = upright(name, photo, MAX_PIXELS)?;

    // Find and straighten the sheet.
    let found = find_sheet(&rgba, w, h);
    let quad = found.map(|f| f.0).unwrap_or([[0.0, 0.0], [f64::from(w), 0.0], [f64::from(w), f64::from(h)], [0.0, f64::from(h)]]);
    let flat = camera::warp(&rgba, w, h, quad).map_err(PdfError::Other)?;
    drop(rgba);

    // The sheet's real shape: the warp's longer side, the other from the measured ratio.
    let (mut fw, mut fh) = (f64::from(flat.width), f64::from(flat.height));
    if let Some(Some(r)) = found.map(|f| f.1) {
        if fw >= fh { fh = fw / r } else { fw = fh * r }
    }
    let as_shot = ("As shot", fw * 72.0 / OUT_DPI, fh * 72.0 / OUT_DPI);
    let mut page = finish_page(&session, &flat.rgb, flat.width, flat.height, (fw, fh), as_shot, opts)?;
    page.edges_found = found.is_some();
    Ok(page)
}

/// Steps 4-7 for a straightened picture: page size, clean-up, solid background, one-page PDF.
/// `shape` is the sheet's real width and height (any unit); `as_shot` is the size used for [`SizeChoice::AsShot`] (and when nothing snaps).
fn finish_page(
    session: &pdfcraft_engine::Session,
    rgb_in: &[u8],
    width: u32,
    height: u32,
    shape: (f64, f64),
    as_shot: (&'static str, f64, f64),
    opts: &ScanOptions,
) -> Result<ScannedPage, PdfError> {
    let (fw, fh) = shape;
    let (size_name, pw, ph) = match opts.size {
        SizeChoice::AsShot => as_shot,
        SizeChoice::Fixed(s) => {
            let (a, b) = if fw <= fh { (s.width, s.height) } else { (s.height, s.width) };
            (s.name, a, b)
        }
        SizeChoice::Auto => snap_size(fw, fh).unwrap_or(as_shot),
    };

    // Pixels for the page at OUT_DPI (SMALL_DPI for small pages) (the picture is stretched to the page's shape when a size
    // was snapped or chosen; the snap allows only a small difference).
    let dpi = if pw.max(ph) <= SMALL_PAGE { SMALL_DPI } else { OUT_DPI };
    let (tw, th) = (((pw / 72.0) * dpi).round().max(1.0) as u32, ((ph / 72.0) * dpi).round().max(1.0) as u32);
    let rgb = resize_rgb(rgb_in, width, height, tw, th);

    let bg = opts.background;
    let (layout, pixels, format) = match opts.look {
        ScanLook::Photo => (ChannelLayout::Rgb, rgb, Format::Jpeg),
        look => {
            let tone = match look {
                ScanLook::Gray => Tone::Gray,
                ScanLook::BlackWhite => Tone::BlackWhite,
                _ => Tone::Color,
            };
            let card = size_name.starts_with("Business card") || size_name == "ID card";
            let shadows = if card { Shadows::Gentle } else { Shadows::Deep };
            let mut px = scan_clean::clean(&rgb, tw as usize, th as usize, tone, opts.level, shadows)
                .ok_or_else(|| PdfError::Other("the page couldn't be cleaned up".into()))?;
            let grey_bg = bg[0] == bg[1] && bg[1] == bg[2];
            match tone {
                Tone::Color => {
                    solid_background_rgb(&mut px, bg);
                    (ChannelLayout::Rgb, px, Format::Jpeg)
                }
                _ if grey_bg => {
                    solid_background_grey(&mut px, bg[0]);
                    let f = if look == ScanLook::BlackWhite { Format::Png } else { Format::Jpeg };
                    (ChannelLayout::Gray, px, f)
                }
                _ => {
                    // A colored background on a gray page: the page becomes RGB.
                    let mut out: Vec<u8> = px.iter().flat_map(|&g| [g, g, g]).collect();
                    solid_background_rgb(&mut out, bg);
                    (ChannelLayout::Rgb, out, Format::Jpeg)
                }
            }
        }
    };
    let img = Image::from_u8(tw, th, layout, pixels).map_err(|e| PdfError::Other(format!("couldn't encode the page: {e}")))?;
    let encoded = craft_image_codecs::encode(&img, format, &EncodeOptions { jpeg_quality: QUALITY, ..Default::default() })
        .map_err(|e| PdfError::Other(format!("couldn't encode the page: {e}")))?;
    let file = if format == Format::Png { "scan.png" } else { "scan.jpg" };
    let pdf = session
        .create_from_images_with_resolution(&[(file.to_owned(), encoded)], ImageResolution::Dpi(dpi))
        .map_err(|e| PdfError::Other(format!("couldn't make the page: {e}")))?;
    Ok(ScannedPage { pdf: Arc::unwrap_or_clone(pdf), size_name, width_pt: pw, height_pt: ph, edges_found: false })
}

/// A saved PDF brought into the scanner: one [`ScannedPage`] per page. Pages with their own
/// text (typed documents, or a scan that was already recognized) are copied unchanged; picture-
/// only pages are cleaned like photos, keeping their size unless `opts.size` says otherwise.
/// `progress(done, total)` is called after each page.
pub fn scan_pdf(name: &str, bytes: &[u8], opts: &ScanOptions, mut progress: impl FnMut(usize, usize)) -> Result<Vec<ScannedPage>, PdfError> {
    let doc = crate::PdfDoc::open_named(name, bytes.to_vec(), None)?;
    let total = doc.page_count();
    if total == 0 {
        return Err(PdfError::Other("that PDF has no pages".into()));
    }
    let mut session = pdfcraft_engine::Session::new();
    session.set_javascript(false);
    let src = Arc::new(bytes.to_vec());
    let id = session.open(name, None, src.clone(), None).map_err(|e| PdfError::Other(format!("couldn't read that PDF: {e}")))?;
    let infos = session.get(id).map(|d| d.info.pages.clone()).ok_or_else(|| PdfError::Other("couldn't read that PDF".into()))?;
    let mut r = PageRenderer::new(src, RenderConfig::default());
    let mut out = Vec::with_capacity(total);
    for p in 0..total {
        let info = infos.get(p).ok_or_else(|| PdfError::Other(format!("page {} is missing", p + 1)))?;
        let (wpt, hpt) = (f64::from(info.width.max(1.0)), f64::from(info.height.max(1.0)));
        if doc.page_has_text(p) {
            out.push(ScannedPage { pdf: doc.extract_pages(&[p])?, size_name: ORIGINAL, width_pt: wpt, height_pt: hpt, edges_found: false });
        } else {
            let scale = ((OUT_DPI / 72.0).min((MAX_PIXELS / (wpt * hpt)).sqrt())) as f32;
            let shot = r.render(RenderRequest { page: p, scale, ..Default::default() });
            if let Some(e) = shot.error {
                return Err(PdfError::Other(format!("page {} couldn't be drawn: {e}", p + 1)));
            }
            let rgb: Vec<u8> = shot.rgba.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
            out.push(finish_page(&session, &rgb, shot.width, shot.height, (wpt, hpt), ("As shot", wpt, hpt), opts)?);
        }
        progress(p + 1, total);
    }
    Ok(out)
}

/// Join scanned pages into one PDF, in order.
pub fn pages_to_pdf(pages: &[ScannedPage]) -> Result<Vec<u8>, PdfError> {
    match pages {
        [] => Err(PdfError::Other("nothing scanned yet".into())),
        [one] => Ok(one.pdf.clone()),
        many => crate::PdfDoc::merge(&many.iter().enumerate().map(|(i, p)| (format!("page{}.pdf", i + 1), p.pdf.clone())).collect::<Vec<_>>()),
    }
}

/// Paper: light and nearly colorless after the clean-up.
fn is_paper(r: u8, g: u8, b: u8) -> bool {
    let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
    lo >= 226 && hi - lo <= 24
}

/// Make every paper pixel exactly `bg`.
fn solid_background_rgb(px: &mut [u8], bg: [u8; 3]) {
    for p in px.chunks_exact_mut(3) {
        if is_paper(p[0], p[1], p[2]) {
            p.copy_from_slice(&bg);
        }
    }
}

fn solid_background_grey(px: &mut [u8], bg: u8) {
    for p in px.iter_mut() {
        if *p >= 226 {
            *p = bg;
        }
    }
}

/// Resize an RGB8 picture to `tw` × `th`: an area average when shrinking (no aliasing on text),
/// bilinear when growing.
fn resize_rgb(src: &[u8], sw: u32, sh: u32, tw: u32, th: u32) -> Vec<u8> {
    if (sw, sh) == (tw, th) {
        return src.to_vec();
    }
    let (sw, sh, tw, th) = (sw as usize, sh as usize, tw as usize, th as usize);
    let mut out = vec![0u8; tw * th * 3];
    let fx = sw as f64 / tw as f64;
    let fy = sh as f64 / th as f64;
    for y in 0..th {
        let y0 = y as f64 * fy;
        let y1 = ((y + 1) as f64 * fy).max(y0 + 1e-6);
        for x in 0..tw {
            let x0 = x as f64 * fx;
            let x1 = ((x + 1) as f64 * fx).max(x0 + 1e-6);
            let mut acc = [0.0f64; 3];
            let mut wsum = 0.0;
            if fx >= 1.0 && fy >= 1.0 {
                // Shrinking: average the source pixels the target pixel covers.
                let (ya, yb) = (y0.floor() as usize, (y1.ceil() as usize).min(sh));
                let (xa, xb) = (x0.floor() as usize, (x1.ceil() as usize).min(sw));
                for sy in ya..yb {
                    let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                    for sx in xa..xb {
                        let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                        let k = wx * wy;
                        let i = (sy * sw + sx) * 3;
                        for c in 0..3 {
                            acc[c] += f64::from(src[i + c]) * k;
                        }
                        wsum += k;
                    }
                }
            } else {
                // Growing: bilinear at the pixel's center.
                let cx = ((x as f64 + 0.5) * fx - 0.5).clamp(0.0, (sw - 1) as f64);
                let cy = ((y as f64 + 0.5) * fy - 0.5).clamp(0.0, (sh - 1) as f64);
                let (xa, ya) = (cx.floor() as usize, cy.floor() as usize);
                let (xb, yb) = ((xa + 1).min(sw - 1), (ya + 1).min(sh - 1));
                let (ax, ay) = (cx - xa as f64, cy - ya as f64);
                for (sx, sy, k) in [(xa, ya, (1.0 - ax) * (1.0 - ay)), (xb, ya, ax * (1.0 - ay)), (xa, yb, (1.0 - ax) * ay), (xb, yb, ax * ay)] {
                    let i = (sy * sw + sx) * 3;
                    for c in 0..3 {
                        acc[c] += f64::from(src[i + c]) * k;
                    }
                    wsum += k;
                }
            }
            let o = (y * tw + x) * 3;
            for c in 0..3 {
                out[o + c] = (acc[c] / wsum.max(1e-9)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn shapes_snap_to_common_sizes() {
        let name = |w: f64, h: f64| snap_size(w, h).map(|s| s.0);
        assert_eq!(name(850.0, 1100.0), Some("Letter"));
        assert_eq!(name(1000.0, 1414.0), Some("A4")); // A4, A5, C5, C6 share this shape
        assert_eq!(name(850.0, 1400.0), Some("Legal"));
        assert_eq!(name(1750.0, 1000.0), Some("Business card (US)")); // landscape
        assert_eq!(name(2300.0, 1000.0), Some("Envelope #10"));
        assert_eq!(name(2000.0, 1000.0), Some("Envelope DL"));
        assert_eq!(name(1000.0, 1200.0), None); // nothing close: kept as shot
        let (n, w, h) = snap_size(400.0, 1600.0).unwrap();
        assert_eq!(n, "Receipt");
        assert!((w - RECEIPT_WIDTH).abs() < 1e-6 && (h / w - 4.0).abs() < 1e-6);
        // Orientation follows the photo.
        let (_, w, h) = snap_size(1100.0, 850.0).unwrap();
        assert!(w > h);
    }

    #[test]
    fn resize_keeps_flat_colors() {
        let src: Vec<u8> = std::iter::repeat_n([10u8, 200, 90], 40 * 30).flatten().collect();
        for (tw, th) in [(20, 15), (80, 60), (33, 17)] {
            let out = resize_rgb(&src, 40, 30, tw, th);
            assert_eq!(out.len(), (tw * th * 3) as usize);
            assert!(out.chunks_exact(3).all(|p| p == [10, 200, 90]));
        }
    }

    #[test]
    fn paper_becomes_the_background_color() {
        let mut px = vec![250, 248, 252, 30, 30, 30, 240, 200, 200];
        solid_background_rgb(&mut px, [255, 250, 235]);
        assert_eq!(&px[0..3], &[255, 250, 235]); // paper
        assert_eq!(&px[3..6], &[30, 30, 30]); // ink stays
        assert_eq!(&px[6..9], &[240, 200, 200]); // pink highlight stays
    }

    /// A synthetic photo: a white sheet with dark "text" bars, tilted, on a dark table.
    fn synthetic_photo() -> Vec<u8> {
        let (w, h) = (900u32, 1200u32);
        // Sheet corners: a Letter sheet (8.5 × 11) seen by a phone camera, tilted 15° and turned
        // a little.
        let f = 0.8 * f64::from(h);
        let (tc, ts) = (15f64.to_radians().cos(), 15f64.to_radians().sin());
        let (rc, rs) = (4f64.to_radians().cos(), 4f64.to_radians().sin());
        let at = |x: f64, y: f64| {
            let (x, y) = (x * rc - y * rs, x * rs + y * rc);
            let z = 14.5 + y * ts;
            [f64::from(w) / 2.0 + f * x / z, f64::from(h) / 2.0 + f * y * tc / z]
        };
        let quad = [at(-4.25, -5.5), at(4.25, -5.5), at(4.25, 5.5), at(-4.25, 5.5)];
        let inside = |x: f64, y: f64| {
            (0..4).all(|i| {
                let (a, b): ([f64; 2], [f64; 2]) = (quad[i], quad[(i + 1) % 4]);
                (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]) >= 0.0
            })
        };
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
                let v = if inside(fx, fy) {
                    if (fy as u32 / 30) % 3 == 1 && (300.0..650.0).contains(&fx) { [40, 40, 40] } else { [235, 232, 225] }
                } else {
                    [70, 55, 45]
                };
                rgb.extend_from_slice(&v);
            }
        }
        let img = Image::from_u8(w, h, ChannelLayout::Rgb, rgb).unwrap();
        craft_image_codecs::encode(&img, Format::Jpeg, &EncodeOptions { jpeg_quality: 90, ..Default::default() }).unwrap()
    }

    #[test]
    fn a_photo_shows_as_it_is_until_it_is_cleaned() {
        let photo = synthetic_photo();
        let p = preview("photo.png", &photo, false).unwrap();
        let (_, w, h) = upright_photo("photo.png", &photo).unwrap();
        assert_eq!((p.len(), p[0].size_name, p[0].width_pt), (1, PREVIEW, 612.0));
        assert!((p[0].height_pt / p[0].width_pt - f64::from(h) / f64::from(w)).abs() < 0.01);
        let shown = crate::PdfDoc::open_bytes(p[0].pdf.clone(), None).unwrap().pages();
        assert!((f64::from(shown[0].width) - 612.0).abs() < 1.5, "{}", shown[0].width);
        // A PDF shows its own pages.
        let two = pages_to_pdf(&[p[0].clone(), p[0].clone()]).unwrap();
        assert_eq!(preview("two.pdf", &two, true).unwrap().len(), 2);
    }

    #[test]
    fn a_photo_becomes_a_straight_clean_page() {
        let photo = synthetic_photo();
        let page = scan_photo("photo.jpg", &photo, &ScanOptions::default()).unwrap();
        assert!(page.edges_found, "the sheet's edges should be found");
        assert_eq!(page.size_name, "Letter");
        assert!((page.width_pt - 612.0).abs() < 1.0 && (page.height_pt - 792.0).abs() < 1.0);
        let doc = crate::PdfDoc::open_bytes(page.pdf.clone(), None).unwrap();
        assert_eq!(doc.pages().len(), 1);
        let p = &doc.pages()[0];
        assert!((p.width - 612.0).abs() < 1.0 && (p.height - 792.0).abs() < 1.0, "{} x {}", p.width, p.height);
        // Two pages join into one PDF.
        let both = pages_to_pdf(&[page.clone(), page]).unwrap();
        assert_eq!(crate::PdfDoc::open_bytes(both, None).unwrap().pages().len(), 2);
    }

    #[test]
    fn a_colored_background_is_used() {
        let photo = synthetic_photo();
        let opts = ScanOptions { background: [250, 240, 200], ..ScanOptions::default() };
        let page = scan_photo("photo.jpg", &photo, &opts).unwrap();
        let mut doc = crate::PdfDoc::open_bytes(page.pdf, None).unwrap();
        let snap = doc.render_page(0, 0.5).unwrap();
        // A corner pixel (paper) is the cream background, give or take JPEG.
        let px = &snap.rgba[(4 * snap.width as usize + 4) * 4..][..3];
        assert!(px.iter().zip([250u8, 240, 200]).all(|(a, b)| (i32::from(*a) - i32::from(b)).abs() <= 8), "{px:?}");
    }
}
