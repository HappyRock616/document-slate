//! Finding the sheet in a photo: where its four corners are and what shape it really has.
//!
//! The engine's edge finder looks for straight lines; it misses sheets that run off the frame,
//! sit next to other things, or lie on a textured surface. This finder looks for the sheet as a
//! region instead:
//! 1. The photo is shrunk to about [`WORK`] pixels and its brightness blurred a little.
//! 2. **Paper vs. background**: one brightness threshold splits the two (Otsu's method). The
//!    bright part is opened (thin bridges to other bright things are cut) and the best piece is
//!    kept: big and near the middle.
//! 3. **Shadows**: the piece grows into darker neighbors as long as the brightness changes
//!    smoothly (a shadow fades in; a sheet's edge is a step). Holes (text, pictures) are filled.
//! 4. **Corners**: the four-cornered shape that covers most of the region's outline; then each
//!    side is fitted to the outline points along it, and neighboring sides meet at the corners.
//! 5. **Real shape** ([`true_ratio`]): a sheet seen at an angle looks shorter one way; the
//!    corners give the camera's tilt back (Zhang and He's rectangle method), so the size can be
//!    recognized.

pub type Point = [f64; 2];

/// Working size: the longer side of the shrunk photo, in pixels.
const WORK: usize = 480;
/// The smallest sheet, as a share of the photo.
const MIN_AREA: f64 = 0.03;
/// Paper and background must differ at least this much in brightness (0-255).
const MIN_CONTRAST: f64 = 30.0;
/// How well the region must fill its four-cornered outline.
const MIN_SQUARENESS: f64 = 0.88;
/// The sharpest corner a sheet can show in a hand-held photo, degrees.
const MIN_CORNER: f64 = 62.0;
/// Shadowed paper and background must differ at least this much on a natural-log scale (a
/// factor of about 1.8).
const SHADOW_SPLIT: f64 = 0.6;
/// The biggest brightness change between neighboring pixels of the shrunk photo that still
/// counts as a shadow fading in (natural-log scale, about 3%).
const SMOOTH_STEP: f32 = 0.03;

/// A sheet found in a photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// Corners in photo pixels: top-left, top-right, bottom-right, bottom-left.
    pub quad: [Point; 4],
    /// The sheet runs off the photo on at least one side (only part of it was photographed).
    pub cut_off: bool,
    /// Width / height of the sheet itself, with the camera's tilt taken out.
    pub ratio: f64,
}

/// Find the sheet in a premultiplied RGBA photo. `None` when nothing stands out from the
/// background, or the sheet fills the whole photo (there is nothing to crop).
pub fn find_page(rgba: &[u8], width: u32, height: u32) -> Option<Found> {
    let (w, h) = (width as usize, height as usize);
    let (region, sw, sh) = sheet_region(rgba, w, h)?;
    if region.is_empty() {
        return None;
    }
    let area = region.iter().filter(|&&r| r).count() as f64 / (sw * sh) as f64;
    if !(MIN_AREA..=0.97).contains(&area) {
        return None;
    }
    // A sheet fills its four-cornered outline; a region that doesn't (bits of a picture, a
    // card whose dark part matches the table) would be straightened into nonsense.
    if squareness(&region, sw, sh).is_none_or(|q| q < MIN_SQUARENESS) {
        return None;
    }
    let outline = outline(&region, sw, sh);
    let hull = simplify(&convex_hull(&outline.iter().map(|&(x, y)| [x as f64 + 0.5, y as f64 + 0.5]).collect::<Vec<_>>()));
    let quad = biggest_quad(&hull)?;
    let quad = refine(quad, &outline).unwrap_or(quad);
    let quad = order(quad)?;
    // A rectangle photographed by hand has corners near square; anything else is a misread.
    if !plausible(&quad) {
        return None;
    }

    let edge = 1.5;
    let cut_off = quad.iter().any(|p| p[0] < edge || p[1] < edge || p[0] > sw as f64 - edge || p[1] > sh as f64 - edge);
    let (fx, fy) = (w as f64 / sw as f64, h as f64 / sh as f64);
    let quad = quad.map(|p| [(p[0] * fx).clamp(0.0, w as f64), (p[1] * fy).clamp(0.0, h as f64)]);
    let ratio = true_ratio(quad, w as f64, h as f64, !cut_off)?;
    Some(Found { quad, cut_off, ratio })
}

/// The sheet as a region of the shrunk photo: (mask, seed mask, width, height). For tools that
/// show what the finder saw.
#[doc(hidden)]
pub fn debug_regions(rgba: &[u8], width: u32, height: u32) -> Option<(Vec<bool>, Vec<bool>, usize, usize)> {
    let (w, h) = (width as usize, height as usize);
    let wk = work(rgba, w, h)?;
    let seed = seed(&wk.lum, wk.w, wk.h)?;
    let (region, _, _) = sheet_region(rgba, w, h)?;
    Some((region, seed, wk.w, wk.h))
}

/// The shrunk photo: brightness (blurred), width, height.
struct Work {
    lum: Vec<f32>,
    w: usize,
    h: usize,
}

fn work(rgba: &[u8], w: usize, h: usize) -> Option<Work> {
    if w < 16 || h < 16 || rgba.len() < w * h * 4 {
        return None;
    }
    let s = (w.max(h) as f64 / WORK as f64).max(1.0);
    let (sw, sh) = (((w as f64 / s).round() as usize).max(8), ((h as f64 / s).round() as usize).max(8));
    let lum = shrink(rgba, w, h, sw, sh);
    Some(Work { lum: blur(&blur(&lum, sw, sh), sw, sh), w: sw, h: sh })
}

/// The bright piece most likely to be the sheet.
fn seed(lum: &[f32], sw: usize, sh: usize) -> Option<Vec<bool>> {
    let (t, lo, hi) = otsu(lum)?;
    if hi - lo < MIN_CONTRAST {
        return None;
    }
    let strong: Vec<bool> = lum.iter().map(|&v| f64::from(v) >= t).collect();
    let strong = dilate(&erode(&strong, sw, sh, 2), sw, sh, 2);
    best_piece(&strong, sw, sh)
}

/// The sheet's region in the shrunk photo, with the shrunk size.
fn sheet_region(rgba: &[u8], w: usize, h: usize) -> Option<(Vec<bool>, usize, usize)> {
    let wk = work(rgba, w, h)?;
    let (sw, sh) = (wk.w, wk.h);
    let piece = seed(&wk.lum, sw, sh)?;
    let mut seed_area = piece.clone();
    fill_holes(&mut seed_area, sw, sh);
    let mut region = seed_area.clone();
    // A shadow is part of the sheet, so the sheet with it must be a better four-cornered shape
    // than without it; growing into the background (a lamp-lit table) makes a blob.
    let before = squareness(&seed_area, sw, sh);
    let accept = |grown: &mut Vec<bool>| {
        fill_holes(grown, sw, sh);
        let after = squareness(grown, sw, sh);
        matches!((before, after), (Some(b), Some(a)) if a >= 0.9 && a >= b - 0.03)
    };
    // The shadow as a whole first; on a mid-tone table, where shadowed paper is about as dark
    // as the lit table, by following the paper's brightness across the shadow instead.
    if let Some(mut grown) = with_shadows(&piece, &seed_area, &wk.lum, sw, sh)
        && accept(&mut grown)
    {
        region = grown;
    } else if let Some(mut grown) = smooth_shadows(&seed_area, &wk.lum, sw, sh)
        && accept(&mut grown)
    {
        region = grown;
    }
    // Thin things touching the sheet (a cable, a lit strip of table) are cut off.
    let opened = dilate(&erode(&region, sw, sh, 3), sw, sh, 3);
    if let Some(main) = best_piece(&opened, sw, sh) {
        region = main;
    }
    Some((region, sw, sh))
}

/// Width / height of the rectangle whose picture is `quad` (top-left, top-right, bottom-right,
/// bottom-left) in a `w` × `h` photo. The focal length is worked out from the corners when
/// `estimate_focal` and the tilt allow it; otherwise a phone's usual one is assumed (a little
/// under the photo's longer side).
pub fn true_ratio(quad: [Point; 4], w: f64, h: f64, estimate_focal: bool) -> Option<f64> {
    let c = |p: Point| [p[0] - w / 2.0, p[1] - h / 2.0, 1.0];
    let (m1, m2, m4, m3) = (c(quad[0]), c(quad[1]), c(quad[2]), c(quad[3]));
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let d2 = dot(cross(m2, m4), m3);
    let d3 = dot(cross(m3, m4), m2);
    if d2.abs() < 1e-9 || d3.abs() < 1e-9 {
        return None;
    }
    let k2 = dot(cross(m1, m4), m3) / d2;
    let k3 = dot(cross(m1, m4), m2) / d3;
    let n2 = [k2 * m2[0] - m1[0], k2 * m2[1] - m1[1], k2 * m2[2] - m1[2]];
    let n3 = [k3 * m3[0] - m1[0], k3 * m3[1] - m1[1], k3 * m3[2] - m1[2]];
    let usual = 0.8 * w.max(h);
    let mut f2 = usual * usual;
    if estimate_focal && (n2[2] * n3[2]).abs() > 1e-9 {
        let est = -(n2[0] * n3[0] + n2[1] * n3[1]) / (n2[2] * n3[2]);
        let lim = w.max(h);
        if est.is_finite() && est > (0.5 * lim).powi(2) && est < (3.0 * lim).powi(2) {
            f2 = est;
        }
    }
    let len = |n: [f64; 3]| n[0] * n[0] + n[1] * n[1] + f2 * n[2] * n[2];
    let r = (len(n2) / len(n3)).sqrt();
    (r.is_finite() && r > 0.0).then_some(r)
}

/// Brightness (0-255) averaged over each target pixel's area.
fn shrink(rgba: &[u8], w: usize, h: usize, sw: usize, sh: usize) -> Vec<f32> {
    let mut sum = vec![0f32; sw * sh];
    let mut count = vec![0u32; sw * sh];
    for y in 0..h {
        let ty = (y * sh / h).min(sh - 1);
        let row = &rgba[y * w * 4..(y + 1) * w * 4];
        for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
            let tx = (x * sw / w).min(sw - 1);
            let i = ty * sw + tx;
            sum[i] += 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]);
            count[i] += 1;
        }
    }
    sum.iter().zip(&count).map(|(s, &c)| s / c.max(1) as f32).collect()
}

/// 3 × 3 box blur (edges clamped).
fn blur(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let at = |x: isize, y: isize| v[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize];
    let mut out = vec![0f32; w * h];
    for y in 0..h as isize {
        for x in 0..w as isize {
            let mut s = 0.0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    s += at(x + dx, y + dy);
                }
            }
            out[y as usize * w + x as usize] = s / 9.0;
        }
    }
    out
}

/// Otsu's threshold: (threshold, mean below, mean above).
fn otsu(v: &[f32]) -> Option<(f64, f64, f64)> {
    let mut hist = [0u64; 256];
    for &x in v {
        hist[x.clamp(0.0, 255.0) as usize] += 1;
    }
    let total: u64 = hist.iter().sum();
    let all: f64 = hist.iter().enumerate().map(|(i, &c)| i as f64 * c as f64).sum();
    let (mut w0, mut s0) = (0u64, 0f64);
    let mut best: Option<(f64, f64, f64, f64)> = None;
    for (t, &c) in hist.iter().enumerate() {
        w0 += c;
        s0 += t as f64 * c as f64;
        let w1 = total - w0;
        if w0 == 0 || w1 == 0 {
            continue;
        }
        let (m0, m1) = (s0 / w0 as f64, (all - s0) / w1 as f64);
        let between = w0 as f64 * w1 as f64 * (m0 - m1).powi(2);
        if best.is_none_or(|b| between > b.0) {
            best = Some((between, t as f64 + 1.0, m0, m1));
        }
    }
    best.map(|b| (b.1, b.2, b.3))
}

fn erode(m: &[bool], w: usize, h: usize, r: isize) -> Vec<bool> {
    morph(m, w, h, r, true)
}

fn dilate(m: &[bool], w: usize, h: usize, r: isize) -> Vec<bool> {
    morph(m, w, h, r, false)
}

/// Square erosion (`all`) or dilation, separable. Outside the photo counts as set when eroding,
/// so a sheet that runs off the photo keeps its edge there.
fn morph(m: &[bool], w: usize, h: usize, r: isize, all: bool) -> Vec<bool> {
    let pass = |src: &[bool], horizontal: bool| -> Vec<bool> {
        let mut out = vec![false; w * h];
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut acc = all;
                for d in -r..=r {
                    let (xx, yy) = if horizontal { (x + d, y) } else { (x, y + d) };
                    let v = if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize { all } else { src[yy as usize * w + xx as usize] };
                    if all { acc &= v } else { acc |= v }
                }
                out[y as usize * w + x as usize] = acc;
            }
        }
        out
    };
    pass(&pass(m, true), false)
}

/// The connected bright piece most likely to be the sheet: big, and near the middle.
fn best_piece(m: &[bool], w: usize, h: usize) -> Option<Vec<bool>> {
    let mut label = vec![0u32; w * h];
    let mut best: Option<(f64, u32)> = None;
    let mut next = 0u32;
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !m[start] || label[start] != 0 {
            continue;
        }
        next += 1;
        label[start] = next;
        stack.push(start);
        let (mut n, mut sx, mut sy) = (0f64, 0f64, 0f64);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            n += 1.0;
            sx += x as f64;
            sy += y as f64;
            for (nx, ny) in neighbors(x, y, w, h) {
                let j = ny * w + nx;
                if m[j] && label[j] == 0 {
                    label[j] = next;
                    stack.push(j);
                }
            }
        }
        if n / ((w * h) as f64) < MIN_AREA {
            continue;
        }
        let (cx, cy) = (sx / n / w as f64 - 0.5, sy / n / h as f64 - 0.5);
        let off = (cx * cx + cy * cy).sqrt() / std::f64::consts::FRAC_1_SQRT_2;
        let score = n * (1.0 - 0.6 * off);
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, next));
        }
    }
    let (_, id) = best?;
    Some(label.iter().map(|&l| l == id).collect())
}

fn neighbors(x: usize, y: usize, w: usize, h: usize) -> impl Iterator<Item = (usize, usize)> {
    let (x, y) = (x as isize, y as isize);
    [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
        .into_iter()
        .filter(move |&(a, b)| a >= 0 && b >= 0 && a < w as isize && b < h as isize)
        .map(|(a, b)| (a as usize, b as usize))
}

/// The bright piece grown into shadowed paper: what isn't the piece splits (on a log scale,
/// where a shadow darkens paper and table alike) into dark background and the brighter rest;
/// the rest connected to the piece is added, without thin strands. `None` when the rest doesn't
/// stand out from the background.
fn with_shadows(piece: &[bool], seed_area: &[bool], lum: &[f32], w: usize, h: usize) -> Option<Vec<bool>> {
    let logs: Vec<f32> = (0..w * h).filter(|&i| !seed_area[i]).map(|i| (lum[i].max(0.0) + 1.0).ln() * 40.0).collect();
    let (t, lo, hi) = otsu(&logs)?;
    if (hi - lo) / 40.0 < SHADOW_SPLIT {
        return None;
    }
    let low = ((t / 40.0).exp() - 1.0) as f32;
    let candidate: Vec<bool> = (0..w * h).map(|i| !seed_area[i] && lum[i] >= low).collect();
    let candidate = dilate(&erode(&candidate, w, h, 2), w, h, 2);
    let mut region = piece.to_vec();
    let mut stack: Vec<usize> = (0..w * h).filter(|&i| region[i]).collect();
    while let Some(i) = stack.pop() {
        for (nx, ny) in neighbors(i % w, i / w, w, h) {
            let j = ny * w + nx;
            if !region[j] && candidate[j] {
                region[j] = true;
                stack.push(j);
            }
        }
    }
    Some(region)
}

/// The sheet grown into its shadow by small steps: a neighbor joins when its brightness is
/// within [`SMOOTH_STEP`] (natural-log scale) of the pixel it is reached from and it lies on no
/// edge (its brightness changes that little in every direction), so a shadow that fades in is
/// followed and the sheet's edge stops it, even where a slanted edge fades along its length.
/// `None` when nothing was added.
fn smooth_shadows(seed_area: &[bool], lum: &[f32], w: usize, h: usize) -> Option<Vec<bool>> {
    let ln: Vec<f32> = lum.iter().map(|&v| (v.max(0.0) + 1.0).ln()).collect();
    let at = |x: usize, y: usize| ln[y * w + x];
    let flat: Vec<bool> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let across = (at((x + 1).min(w - 1), y) - at(x.saturating_sub(1), y)).abs();
            let down = (at(x, (y + 1).min(h - 1)) - at(x, y.saturating_sub(1))).abs();
            across.max(down) / 2.0 <= SMOOTH_STEP
        })
        .collect();
    let mut region = seed_area.to_vec();
    let mut stack: Vec<usize> = (0..w * h).filter(|&i| region[i]).collect();
    let mut added = 0usize;
    while let Some(i) = stack.pop() {
        for (nx, ny) in neighbors(i % w, i / w, w, h) {
            let j = ny * w + nx;
            if !region[j] && flat[j] && (ln[j] - ln[i]).abs() <= SMOOTH_STEP {
                region[j] = true;
                added += 1;
                stack.push(j);
            }
        }
    }
    // Thin strands along the grain of a table are not paper.
    let region = dilate(&erode(&region, w, h, 2), w, h, 2);
    (added > 0).then_some(region)
}

/// How well a region fills the biggest four-cornered shape inside its outline (1 = exactly).
fn squareness(region: &[bool], w: usize, h: usize) -> Option<f64> {
    let outline = outline(region, w, h);
    let hull = simplify(&convex_hull(&outline.iter().map(|&(x, y)| [x as f64 + 0.5, y as f64 + 0.5]).collect::<Vec<_>>()));
    let quad = biggest_quad(&hull)?;
    let inside = region.iter().filter(|&&r| r).count() as f64;
    Some((inside / area(&quad).max(1.0)).min(area(&quad) / inside.max(1.0)))
}

/// Set every pixel the outside can't reach (text, pictures inside the sheet).
fn fill_holes(region: &mut [bool], w: usize, h: usize) {
    let mut outside = vec![false; w * h];
    let mut stack: Vec<usize> = (0..w * h).filter(|&i| (i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1) && !region[i]).collect();
    for &i in &stack {
        outside[i] = true;
    }
    while let Some(i) = stack.pop() {
        for (nx, ny) in neighbors(i % w, i / w, w, h) {
            let j = ny * w + nx;
            if !region[j] && !outside[j] {
                outside[j] = true;
                stack.push(j);
            }
        }
    }
    for (r, o) in region.iter_mut().zip(outside) {
        *r = !o;
    }
}

/// Region pixels on its border (next to the outside or the photo's edge).
fn outline(region: &[bool], w: usize, h: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if region[y * w + x] && (x == 0 || y == 0 || x == w - 1 || y == h - 1 || neighbors(x, y, w, h).any(|(a, b)| !region[b * w + a])) {
                out.push((x, y));
            }
        }
    }
    out
}

fn cross(o: Point, a: Point, b: Point) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Convex hull (monotone chain), counter-clockwise in math terms.
fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut lower: Vec<Point> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<Point> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Drop hull corners that hardly bend (the outline's pixel steps), until at most 40 are left.
fn simplify(hull: &[Point]) -> Vec<Point> {
    let mut h = hull.to_vec();
    let mut tol = 0.5;
    loop {
        let mut changed = true;
        while changed && h.len() > 4 {
            changed = false;
            let n = h.len();
            let (mut best, mut at) = (f64::MAX, 0);
            for i in 0..n {
                let a = cross(h[(i + n - 1) % n], h[i], h[(i + 1) % n]).abs() / 2.0;
                if a < best {
                    best = a;
                    at = i;
                }
            }
            if best <= tol {
                h.remove(at);
                changed = true;
            }
        }
        if h.len() <= 40 {
            return h;
        }
        tol *= 2.0;
    }
}

fn area(q: &[Point]) -> f64 {
    let n = q.len();
    (0..n).map(|i| q[i][0] * q[(i + 1) % n][1] - q[(i + 1) % n][0] * q[i][1]).sum::<f64>().abs() / 2.0
}

/// The four hull corners that enclose the most area.
fn biggest_quad(hull: &[Point]) -> Option<[Point; 4]> {
    let n = hull.len();
    if n < 4 {
        return None;
    }
    let mut best: Option<(f64, [Point; 4])> = None;
    for i in 0..n {
        for j in i + 1..n {
            for k in j + 1..n {
                for l in k + 1..n {
                    let q = [hull[i], hull[j], hull[k], hull[l]];
                    let a = area(&q);
                    if best.is_none_or(|b| a > b.0) {
                        best = Some((a, q));
                    }
                }
            }
        }
    }
    best.map(|b| b.1)
}

/// Fit each side to the outline points along it and meet neighboring sides at the corners.
/// The fit is trimmed: points far from the line (a bump, a leak) are dropped and it is fitted
/// again, so the straight edge most of the points lie on wins.
fn refine(q: [Point; 4], outline: &[(usize, usize)]) -> Option<[Point; 4]> {
    let mut lines = Vec::with_capacity(4);
    for i in 0..4 {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy);
        if len < 4.0 {
            return None;
        }
        let band = (len * 0.04).max(3.0);
        let mut near: Vec<Point> = outline
            .iter()
            .map(|&(x, y)| [x as f64 + 0.5, y as f64 + 0.5])
            .filter(|p| {
                let t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (len * len);
                let d = ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / len;
                (0.1..=0.9).contains(&t) && d <= band
            })
            .collect();
        if near.len() < 8 {
            return None;
        }
        let mut line = fit_line(&near)?;
        for _ in 0..4 {
            let dist = |p: &Point| ((p[0] - line.0[0]) * line.1[1] - (p[1] - line.0[1]) * line.1[0]).abs();
            near.sort_by(|p, q| dist(p).total_cmp(&dist(q)));
            let keep = (near.len() * 7 / 10).max(8).min(near.len());
            near.truncate(keep);
            line = fit_line(&near)?;
        }
        lines.push(line);
    }
    let mut out = q;
    for i in 0..4 {
        let p = meet(lines[(i + 3) % 4], lines[i])?;
        let reach = (q[(i + 1) % 4][0] - q[i][0]).hypot(q[(i + 1) % 4][1] - q[i][1]) * 0.15;
        if (p[0] - q[i][0]).hypot(p[1] - q[i][1]) > reach.max(6.0) {
            return None;
        }
        out[i] = p;
    }
    Some(out)
}

/// A line through `pts` (total least squares): (point on it, direction).
fn fit_line(pts: &[Point]) -> Option<(Point, Point)> {
    let n = pts.len() as f64;
    let (mx, my) = (pts.iter().map(|p| p[0]).sum::<f64>() / n, pts.iter().map(|p| p[1]).sum::<f64>() / n);
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for p in pts {
        let (x, y) = (p[0] - mx, p[1] - my);
        sxx += x * x;
        syy += y * y;
        sxy += x * y;
    }
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let d = [angle.cos(), angle.sin()];
    (d[0].is_finite() && d[1].is_finite()).then_some(([mx, my], d))
}

fn meet(a: (Point, Point), b: (Point, Point)) -> Option<Point> {
    let det = a.1[0] * b.1[1] - a.1[1] * b.1[0];
    if det.abs() < 1e-6 {
        return None;
    }
    let t = ((b.0[0] - a.0[0]) * b.1[1] - (b.0[1] - a.0[1]) * b.1[0]) / det;
    Some([a.0[0] + t * a.1[0], a.0[1] + t * a.1[1]])
}

/// Every corner between [`MIN_CORNER`] and 180° − that, and the shape convex.
fn plausible(q: &[Point; 4]) -> bool {
    (0..4).all(|i| {
        let (p, a, b) = (q[i], q[(i + 3) % 4], q[(i + 1) % 4]);
        let (u, v) = ([a[0] - p[0], a[1] - p[1]], [b[0] - p[0], b[1] - p[1]]);
        let cos = (u[0] * v[0] + u[1] * v[1]) / (u[0].hypot(u[1]) * v[0].hypot(v[1])).max(1e-9);
        let angle = cos.clamp(-1.0, 1.0).acos().to_degrees();
        (MIN_CORNER..=180.0 - MIN_CORNER).contains(&angle)
    }) && (0..4).all(|i| cross(q[i], q[(i + 1) % 4], q[(i + 2) % 4]) > 0.0)
}

/// Corners as top-left, top-right, bottom-right, bottom-left (y grows downward).
fn order(q: [Point; 4]) -> Option<[Point; 4]> {
    let c = [q.iter().map(|p| p[0]).sum::<f64>() / 4.0, q.iter().map(|p| p[1]).sum::<f64>() / 4.0];
    let mut v = q.to_vec();
    v.sort_by(|a, b| (a[1] - c[1]).atan2(a[0] - c[0]).total_cmp(&(b[1] - c[1]).atan2(b[0] - c[0])));
    // Sorted by angle from -180°: the first is up-left of the center (top-left) or left of it.
    let start = (0..4).min_by(|&i, &j| (v[i][0] + v[i][1]).total_cmp(&(v[j][0] + v[j][1])))?;
    Some(std::array::from_fn(|i| v[(start + i) % 4]))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A tilted light card on a darker, noisy table, partly in shadow.
    fn photo(w: usize, h: usize, quad: [Point; 4], shadow: bool) -> Vec<u8> {
        let inside = |x: f64, y: f64| (0..4).all(|i| cross(quad[i], quad[(i + 1) % 4], [x, y]) >= 0.0);
        let mut px = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let noise = ((x * 7919 + y * 104_729) % 23) as f64 - 11.0;
                let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
                let mut v = if inside(fx, fy) { 225.0 } else { 45.0 + noise };
                if shadow {
                    // A soft shadow across the lower left.
                    let s = ((fx + (h as f64 - fy)) / (w as f64)).clamp(0.0, 1.0);
                    v *= 0.45 + 0.55 * s;
                }
                let v = v.clamp(0.0, 255.0) as u8;
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        px
    }

    #[test]
    fn a_card_on_a_table_is_found_with_its_shape() {
        let (w, h) = (900, 1200);
        // A 3.5 × 2 shape, a little rotated.
        let quad = [[150.0, 420.0], [740.0, 460.0], [718.0, 798.0], [128.0, 758.0]];
        let f = find_page(&photo(w, h, quad, false), w as u32, h as u32).expect("found");
        for (a, b) in f.quad.iter().zip(quad) {
            assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 8.0, "{:?} vs {:?}", f.quad, quad);
        }
        assert!(!f.cut_off);
        assert!((f.ratio - 1.75).abs() < 0.06, "{}", f.ratio);
    }

    #[test]
    fn a_shadowed_sheet_is_found_whole() {
        let (w, h) = (900, 1200);
        let quad = [[80.0, 90.0], [820.0, 110.0], [800.0, 1100.0], [100.0, 1080.0]];
        let f = find_page(&photo(w, h, quad, true), w as u32, h as u32).expect("found");
        for (a, b) in f.quad.iter().zip(quad) {
            assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 12.0, "{:?} vs {:?}", f.quad, quad);
        }
    }

    #[test]
    fn a_shadow_on_a_mid_tone_table_is_followed_to_the_edge() {
        // A tilted sheet on a mid-gray table; a shadow darkens the right side so much that the
        // shadowed paper is about as dark as the lit table.
        let (w, h) = (900usize, 1200usize);
        let quad = [[120.0, 140.0], [800.0, 110.0], [830.0, 1060.0], [90.0, 1090.0]];
        let inside = |x: f64, y: f64| (0..4).all(|i| cross(quad[i], quad[(i + 1) % 4], [x, y]) >= 0.0);
        let mut px = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let noise = ((x * 7919 + y * 104_729) % 13) as f64 - 6.0;
                let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
                let v = if inside(fx, fy) { 230.0 } else { 120.0 + noise };
                let shade = 1.0 - 0.5 * ((fx / w as f64 - 0.45) / 0.5).clamp(0.0, 1.0);
                let v = (v * shade).clamp(0.0, 255.0) as u8;
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let f = find_page(&px, w as u32, h as u32).expect("found");
        for (a, b) in f.quad.iter().zip(quad) {
            assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 12.0, "{:?} vs {:?}", f.quad, quad);
        }
    }

    #[test]
    fn a_tilted_view_gives_the_real_shape() {
        // A Letter sheet seen from below: the top is narrower than the bottom, so the picture's
        // outline is a trapezoid, shorter than the sheet.
        let (w, h) = (3000.0, 4000.0);
        let f = 0.8 * h;
        let project = |x: f64, y: f64, z: f64| [w / 2.0 + f * x / z, h / 2.0 + f * y / z];
        // The sheet: 8.5 × 11, tilted 25° about the x axis, 30 units away.
        let (c, s) = (25f64.to_radians().cos(), 25f64.to_radians().sin());
        let at = |x: f64, y: f64| project(x, y * c, 30.0 + y * s);
        let quad = [at(-4.25, -5.5), at(4.25, -5.5), at(4.25, 5.5), at(-4.25, 5.5)];
        let naive = (quad[1][0] - quad[0][0] + quad[2][0] - quad[3][0]) / (quad[3][1] - quad[0][1] + quad[2][1] - quad[1][1]);
        let r = true_ratio(quad, w, h, true).unwrap();
        assert!((r - 8.5 / 11.0).abs() < 0.01, "{r}");
        assert!((naive - 8.5 / 11.0).abs() > 0.03, "the test should need the correction: {naive}");
    }
}
