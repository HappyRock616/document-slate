//! Making a straightened photo look like a printed page: the paper turns flat white whatever
//! the lighting (shadows, a warm lamp, a dim corner), and only the print is kept.
//!
//! 1. **The light on the paper** is measured on a fine grid (about 1/48 of the page per cell):
//!    the brightest pixels of each cell are the paper there. Cells that aren't paper (a photo, a color
//!    band, a big dark logo) are told apart by color and brightness, and take the light of the
//!    paper around them instead.
//! 2. **Divided out**, per channel: shadows and color casts go, the paper becomes white.
//! 3. **Tone**: what is nearly paper becomes paper, ink becomes solid; faint color noise (from
//!    dark shadows) turns gray, and lone dark specks go.

/// How a page is cleaned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Color,
    Gray,
    BlackWhite,
}

/// Cells across the shorter side of the page.
const CELLS: usize = 48;
/// How dark a shadow on the paper may be (relative to the lit paper) and still be lifted to
/// white. Anything darker is print.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shadows {
    /// Sheets of paper: hands and phones cast deep shadows on them (down to about a fifth of
    /// the light).
    Deep,
    /// Cards: too small to be partly shadowed, and often printed with gray or dark bands that
    /// must stay; only the light falling off across the card (to about 60 %) is evened out.
    Gentle,
}

impl Shadows {
    fn floor(self) -> f32 {
        match self {
            Shadows::Deep => 0.22,
            Shadows::Gentle => 0.8,
        }
    }
}
/// …and darkened about evenly in every channel: the strongest channel's share of the paper's
/// at most this many times the weakest's (a shadow lit by another lamp shifts the color a
/// little; colored print a lot).
const SHADE_SPREAD: f32 = 2.4;

/// Clean `rgb` (`w` × `h`, RGB8) at `level` 0…100, lifting `shadows`. Returns RGB8 for [`Tone::Color`], one byte
/// per pixel otherwise. `None` when the buffer doesn't match the size.
pub fn clean(rgb: &[u8], w: usize, h: usize, tone: Tone, level: u8, shadows: Shadows) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || rgb.len() != w.checked_mul(h)?.checked_mul(3)? {
        return None;
    }
    let light = paper_light(rgb, w, h, shadows.floor());
    let k = f32::from(level.min(100)) / 100.0;
    // What reaches white and what reaches black (relative to the paper).
    let white = 1.0 - 0.16 * k;
    let black = 0.28 * k;
    // Where the light was dim (high gain) the paper is noisier: white starts a little lower.
    let stretch = |v: f32, gain: f32| {
        let white = white - (0.025 * (gain - 2.0)).clamp(0.0, 0.12);
        ((v - black) / (white - black).max(0.05)).clamp(0.0, 1.0)
    };
    let threshold = 0.45 + 0.4 * k;

    // Divided by the light: brightness and color apart. Where the light was dim the gain is
    // high and so is the noise: the brightness is smoothed there, and the color always is (so
    // only real color survives, not speckle).
    let mut lum = vec![0f32; w * h];
    let mut chroma = vec![[0f32; 3]; w * h];
    let mut gain = vec![0f32; w * h];
    // How much the weakest channel was raised: its noise grows as much.
    let mut color_gain = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let b = light.at(x, y);
            let e: [f32; 3] = std::array::from_fn(|c| (f32::from(rgb[i * 3 + c]) / 255.0 / b[c].max(0.04)).min(1.3));
            let l = 0.299 * e[0] + 0.587 * e[1] + 0.114 * e[2];
            lum[i] = l;
            chroma[i] = e.map(|v| v - l);
            gain[i] = 1.0 / lum3(b).max(0.04);
            color_gain[i] = 1.0 / b[0].min(b[1]).min(b[2]).max(0.04);
        }
    }
    let soft = box3(&box3(&lum, w, h), w, h);
    // Paper is told by its neighborhood (5 × 5), not pixel by pixel, so noise doesn't speckle it.
    let around = soft.clone();
    for i in 0..w * h {
        let a = ((gain[i] - 1.6) / 3.0).clamp(0.0, 0.8);
        lum[i] = lum[i] * (1.0 - a) + soft[i] * a;
    }
    let chroma = box_chroma(&chroma, w, h, 3);

    let n = if tone == Tone::Color { 3 } else { 1 };
    let mut out = Vec::with_capacity(w * h * n);
    for i in 0..w * h {
        let l = lum[i];
        // Only a dip about as deep as the noise there is wiped, never faint print.
        let noise = (0.10 + 0.04 * (gain[i] - 1.0)).clamp(0.10, 0.30);
        if tone != Tone::BlackWhite && stretch(around[i] + 0.03, gain[i]) >= 1.0 && l >= around[i] - noise {
            out.extend(std::iter::repeat_n(255u8, n));
            continue;
        }
        match tone {
            Tone::Color => {
                let ch = chroma[i];
                let size = ch.iter().fold(0f32, |m, v| m.max(v.abs()));
                // Faint color (a tint, what is left of noise) turns gray; real color stays.
                // A channel raised past about 8× is too noisy to tell color by.
                let floor = if color_gain[i] >= 8.0 { 9.0 } else { 0.10 * (color_gain[i] / 3.0).max(1.0) };
                let keep = ((size - floor) / 0.08).clamp(0.0, 1.0);
                for c in ch {
                    out.push((stretch(l + c * keep, gain[i]) * 255.0).round() as u8);
                }
            }
            Tone::Gray => out.push((stretch(l, gain[i]) * 255.0).round() as u8),
            Tone::BlackWhite => out.push(if l < threshold { 0 } else { 255 }),
        }
    }
    despeckle(&mut out, n, w, h);
    if shadows == Shadows::Deep {
        wash_edges(&mut out, n, w, h);
    }
    Some(out)
}

/// Share of the short side, from each edge, where leftovers of the background may remain.
const EDGE_BAND: f32 = 0.06;

/// Whiten what is left of the background along the page edges: a curled corner or an edge that
/// is not quite straight leaves a sliver of table in the picture. Anything not white that touches
/// the border and stays within a thin band along it goes; a dark patch that reaches further in
/// (a picture printed to the edge) stays. Pages only: cards are often printed to the edge.
fn wash_edges(px: &mut [u8], n: usize, w: usize, h: usize) {
    let band = ((w.min(h) as f32 * EDGE_BAND).round() as usize).max(2);
    let lum = |px: &[u8], i: usize| -> u32 {
        if n == 3 { (u32::from(px[i * 3]) * 299 + u32::from(px[i * 3 + 1]) * 587 + u32::from(px[i * 3 + 2]) * 114) / 1000 } else { u32::from(px[i]) }
    };
    let inside = |i: usize| {
        let (x, y) = (i % w, i / w);
        x.min(w - 1 - x).min(y).min(h - 1 - y) >= band
    };
    let mut seen = vec![false; w * h];
    let border = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1]));
    for start in border.collect::<Vec<_>>() {
        if seen[start] || lum(px, start) >= 230 {
            continue;
        }
        // One patch of not-white connected to the border.
        seen[start] = true;
        let mut patch = vec![start];
        let mut deep = false;
        let mut k = 0;
        while k < patch.len() {
            let i = patch[k];
            k += 1;
            deep |= inside(i);
            let (x, y) = (i % w, i / w);
            let next = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            for j in next.into_iter().flatten() {
                if !seen[j] && lum(px, j) < 230 {
                    seen[j] = true;
                    patch.push(j);
                }
            }
        }
        if !deep {
            for i in patch {
                px[i * n..i * n + n].fill(255);
            }
        }
    }
}

/// 3 × 3 box blur.
fn box3(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (mut s, mut n) = (0.0, 0.0);
            for yy in y.saturating_sub(1)..(y + 2).min(h) {
                for xx in x.saturating_sub(1)..(x + 2).min(w) {
                    s += v[yy * w + xx];
                    n += 1.0;
                }
            }
            out[y * w + x] = s / n;
        }
    }
    out
}

/// Box blur of radius `r` (separable) for three-component values.
fn box_chroma(v: &[[f32; 3]], w: usize, h: usize, r: usize) -> Vec<[f32; 3]> {
    let pass = |src: &[[f32; 3]], horizontal: bool| -> Vec<[f32; 3]> {
        let mut out = vec![[0f32; 3]; w * h];
        let (lines, along) = if horizontal { (h, w) } else { (w, h) };
        for line in 0..lines {
            let at = |k: usize| {
                if horizontal { line * w + k } else { k * w + line }
            };
            for k in 0..along {
                let (a, b) = (k.saturating_sub(r), (k + r + 1).min(along));
                let mut s = [0f32; 3];
                for j in a..b {
                    let p = src[at(j)];
                    for c in 0..3 {
                        s[c] += p[c];
                    }
                }
                let n = (b - a) as f32;
                out[at(k)] = s.map(|v| v / n);
            }
        }
        out
    };
    pass(&pass(v, true), false)
}

/// The light on the paper: a grid of per-channel levels (0…1), read back smoothly.
struct Light {
    cols: usize,
    rows: usize,
    cell: f32,
    cells: Vec<[f32; 3]>,
    /// 1 where the cell wasn't paper and its light was taken from the paper around it (its
    /// color is a guess there), 0 where it was measured.
    guessed: Vec<f32>,
}

impl Light {
    fn get(&self, cx: isize, cy: isize) -> [f32; 3] {
        let cx = cx.clamp(0, self.cols as isize - 1) as usize;
        let cy = cy.clamp(0, self.rows as isize - 1) as usize;
        self.cells[cy * self.cols + cx]
    }

    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        let fx = (x as f32 + 0.5) / self.cell - 0.5;
        let fy = (y as f32 + 0.5) / self.cell - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (ax, ay) = (fx - x0, fy - y0);
        let (x0, y0) = (x0 as isize, y0 as isize);
        let (a, b, c, d) = (self.get(x0, y0), self.get(x0 + 1, y0), self.get(x0, y0 + 1), self.get(x0 + 1, y0 + 1));
        std::array::from_fn(|i| (a[i] * (1.0 - ax) + b[i] * ax) * (1.0 - ay) + (c[i] * (1.0 - ax) + d[i] * ax) * ay)
    }
}

fn lum3(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

fn paper_light(rgb: &[u8], w: usize, h: usize, shade_floor: f32) -> Light {
    let cell = (w.min(h) / CELLS).max(6);
    let (cols, rows) = (w.div_ceil(cell), h.div_ceil(cell));
    // Each cell's paper: the average color of its brightest tenth of pixels (by brightness, so
    // bright red ink next to the paper doesn't count as reddish light).
    let mut level = Vec::with_capacity(cols * rows);
    let mut hist = [0u32; 256];
    let lum8 = |i: usize| ((u32::from(rgb[i]) * 299 + u32::from(rgb[i + 1]) * 587 + u32::from(rgb[i + 2]) * 114) / 1000) as usize;
    for cy in 0..rows {
        for cx in 0..cols {
            let (ys, xs) = (cy * cell..((cy + 1) * cell).min(h), cx * cell..((cx + 1) * cell).min(w));
            hist.fill(0);
            let mut count = 0u32;
            for y in ys.clone() {
                for x in xs.clone() {
                    hist[lum8((y * w + x) * 3)] += 1;
                    count += 1;
                }
            }
            let want = (count as f32 * 0.9) as u32;
            let mut seen = 0;
            let cut = hist
                .iter()
                .position(|&n| {
                    seen += n;
                    seen > want
                })
                .unwrap_or(255);
            let mut sum = [0f32; 3];
            let mut n = 0f32;
            for y in ys.clone() {
                for x in xs.clone() {
                    let i = (y * w + x) * 3;
                    if lum8(i) >= cut {
                        for c in 0..3 {
                            sum[c] += f32::from(rgb[i + c]);
                        }
                        n += 1.0;
                    }
                }
            }
            level.push(sum.map(|v| v / n.max(1.0) / 255.0));
        }
    }
    // The page's paper: the median color of its brightest third of cells.
    let mut by_lum: Vec<[f32; 3]> = level.clone();
    by_lum.sort_by(|a, b| lum3(*b).total_cmp(&lum3(*a)));
    let top = &by_lum[..(by_lum.len() / 3).max(1)];
    let paper: [f32; 3] = std::array::from_fn(|c| {
        let mut v: Vec<f32> = top.iter().map(|p| p[c]).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    });
    let paper_lum = lum3(paper).max(0.05);
    let is_paper = |p: [f32; 3]| {
        let share: [f32; 3] = std::array::from_fn(|c| p[c] / paper[c].max(0.02));
        let (lo, hi) = (share[0].min(share[1]).min(share[2]), share[0].max(share[1]).max(share[2]));
        lum3(p) >= shade_floor * paper_lum && hi <= SHADE_SPREAD * lo.max(0.01)
    };
    let mut known: Vec<Option<[f32; 3]>> = level.iter().map(|&p| is_paper(p).then_some(p)).collect();
    let guessed: Vec<f32> = known.iter().map(|k| if k.is_some() { 0.0 } else { 1.0 }).collect();
    if known.iter().all(Option::is_none) {
        known = vec![Some(paper); level.len()];
    }
    // Cells that aren't paper take the average of their paper neighbors, ring by ring.
    loop {
        let missing: Vec<usize> = (0..known.len()).filter(|&i| known[i].is_none()).collect();
        if missing.is_empty() {
            break;
        }
        let mut filled = Vec::new();
        for &i in &missing {
            let (x, y) = ((i % cols) as isize, (i / cols) as isize);
            let mut sum = [0.0f32; 3];
            let mut n = 0.0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= cols as isize || ny >= rows as isize {
                        continue;
                    }
                    if let Some(p) = known[ny as usize * cols + nx as usize] {
                        for c in 0..3 {
                            sum[c] += p[c];
                        }
                        n += 1.0;
                    }
                }
            }
            if n > 0.0 {
                filled.push((i, sum.map(|s| s / n)));
            }
        }
        if filled.is_empty() {
            break;
        }
        for (i, p) in filled {
            known[i] = Some(p);
        }
    }
    let cells: Vec<[f32; 3]> = known.into_iter().map(|p| p.unwrap_or(paper)).collect();
    // Smoothed once (3 × 3), so cell borders don't show.
    let get = |cells: &Vec<[f32; 3]>, x: isize, y: isize| cells[(y.clamp(0, rows as isize - 1) as usize) * cols + x.clamp(0, cols as isize - 1) as usize];
    let mut smooth = Vec::with_capacity(cells.len());
    for y in 0..rows as isize {
        for x in 0..cols as isize {
            let mut s = [0.0f32; 3];
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let v = get(&cells, x + dx, y + dy);
                    for c in 0..3 {
                        s[c] += v[c] / 9.0;
                    }
                }
            }
            smooth.push(s);
        }
    }
    Light { cols, rows, cell: cell as f32, cells: smooth, guessed }
}

/// Lighten dark pixels with at most one dark neighbor (specks), in place.
fn despeckle(px: &mut [u8], n: usize, w: usize, h: usize) {
    let lum = |i: usize| -> u32 {
        if n == 3 { (u32::from(px[i * 3]) * 299 + u32::from(px[i * 3 + 1]) * 587 + u32::from(px[i * 3 + 2]) * 114) / 1000 } else { u32::from(px[i]) }
    };
    let dark: Vec<bool> = (0..w * h).map(|i| lum(i) < 128).collect();
    for y in 0..h {
        for x in 0..w {
            if !dark[y * w + x] {
                continue;
            }
            let mut near = 0;
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    let (nx, ny) = (x as isize + dx, y as isize + dy);
                    if (dx, dy) != (0, 0) && nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h && dark[ny as usize * w + nx as usize] {
                        near += 1;
                    }
                }
            }
            if near <= 1 {
                px[(y * w + x) * n..(y * w + x) * n + n].fill(255);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn shadowed_paper_turns_white_and_ink_stays_dark() {
        let (w, h) = (400, 300);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                // Warm paper, darker toward the left (a shadow), with ink lines.
                let light = 0.4 + 0.6 * x as f32 / w as f32;
                let ink = y % 20 < 3 && x % 40 < 30;
                let p = if ink { [40.0, 35.0, 30.0] } else { [235.0, 215.0, 180.0] };
                rgb.extend(p.map(|v: f32| (v * light) as u8));
            }
        }
        let out = clean(&rgb, w, h, Tone::Color, 70, Shadows::Deep).unwrap();
        let px = |x: usize, y: usize| &out[(y * w + x) * 3..(y * w + x) * 3 + 3];
        // Paper in the shadow and in the light: white.
        for x in [10, 200, 390] {
            assert!(px(x + 5, 10).iter().all(|&v| v >= 250), "{x}: {:?}", px(x + 5, 10));
        }
        // Ink, even in the shadow: dark.
        assert!(px(10, 21).iter().all(|&v| v < 90), "{:?}", px(10, 21));
    }

    #[test]
    fn a_gray_band_on_a_card_stays() {
        let (w, h) = (500, 286);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let v = if y > 150 { 120 } else { 240 };
                rgb.extend([v, v, v]);
            }
        }
        let out = clean(&rgb, w, h, Tone::Gray, 70, Shadows::Gentle).unwrap();
        assert!(out[200 * w + 250] < 200, "the band should stay gray: {}", out[200 * w + 250]);
        assert!(out[50 * w + 250] == 255);
    }

    #[test]
    fn a_sliver_of_table_at_the_edge_goes_but_a_picture_there_stays() {
        let (w, h) = (400, 520);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                // A dark sliver of table down the top of the right edge (thinner than the band),
                // a dark picture printed to the left edge and reaching well into the page, and a
                // text line near (not at) the bottom edge.
                let sliver = x >= w - 12 && y < 200;
                let picture = x < 80 && (200..300).contains(&y);
                let text = (h - 20..h - 16).contains(&y) && (100..300).contains(&x);
                let p = if sliver {
                    [50, 45, 40]
                } else if picture {
                    [30, 30, 30]
                } else if text {
                    [30, 30, 30]
                } else {
                    [235, 230, 220]
                };
                rgb.extend(p);
            }
        }
        let out = clean(&rgb, w, h, Tone::Gray, 70, Shadows::Deep).unwrap();
        assert_eq!(out[100 * w + w - 5], 255, "the sliver goes");
        assert!(out[250 * w + 40] < 128, "the picture stays");
        assert!(out[(h - 18) * w + 200] < 128, "the text stays");
    }

    #[test]
    fn a_color_picture_keeps_its_color() {
        let (w, h) = (400, 300);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let p = if (100..300).contains(&x) && (80..220).contains(&y) { [200, 90, 40] } else { [240, 240, 235] };
                rgb.extend(p);
            }
        }
        let out = clean(&rgb, w, h, Tone::Color, 70, Shadows::Deep).unwrap();
        let p = &out[(150 * w + 200) * 3..(150 * w + 200) * 3 + 3];
        assert!(p[0] > p[2] + 80, "the orange should stay orange: {p:?}");
    }
}

/// The light grid as text rows (brightness 0-9 per cell, `?` where guessed, `r`/`b` where the
/// light is reddish/bluish), for looking at what the clean-up measured.
#[doc(hidden)]
pub fn debug_light(rgb: &[u8], w: usize, h: usize, shadows: Shadows) -> Vec<String> {
    let l = paper_light(rgb, w, h, shadows.floor());
    (0..l.rows)
        .map(|y| {
            (0..l.cols)
                .map(|x| {
                    let c = l.cells[y * l.cols + x];
                    let tint = if c[0] > c[2] * 1.25 {
                        'r'
                    } else if c[2] > c[0] * 1.0 {
                        'b'
                    } else {
                        ' '
                    };
                    let g = if l.guessed[y * l.cols + x] > 0.5 { '?' } else { char::from(b'0' + (lum3(c) * 9.99) as u8) };
                    format!("{g}{tint}")
                })
                .collect()
        })
        .collect()
}
