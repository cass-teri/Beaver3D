//! Pack flattened charts into the unit square, a padding apart.
//!
//! Each chart is turned to its smallest bounding rectangle, then drawn
//! conservatively into a bitmap at the texture resolution and widened by half
//! the padding, so charts whose footprints do not overlap are at least the
//! padding apart. Charts are placed largest first at the lowest, then
//! leftmost, free spot, in whichever quarter turn sits lowest, so smaller
//! charts fill the gaps that larger ones leave and curved charts nest. The scale is searched for the largest at
//! which everything fits; all charts share it, so texel density is even.

use super::flatten::{P2, hull, orient};
use super::unwrap::{Control, Failure};
use std::sync::Mutex;

pub(super) struct Island {
    /// Chart UVs in scene units; replaced by their place in the square.
    pub(super) points: Vec<P2>,
    pub(super) triangles: Vec<[u32; 3]>,
    pub(super) area: f64,
}

pub(super) struct Packed {
    /// Share of the square the charts cover.
    pub(super) coverage: f64,
    /// Pixels kept between charts at the requested resolution.
    pub(super) padding: u32,
}

/// The angle of the points' smallest bounding rectangle and its size along
/// that angle and across it.
fn smallest_rectangle(points: &[P2]) -> (f64, P2) {
    let outline = hull(points);
    let mut best = (f64::INFINITY, 0., [0.; 2]);
    for i in 0..outline.len() {
        let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
        let angle = (b[1] - a[1]).atan2(b[0] - a[0]);
        let (sin, cos) = (-angle).sin_cos();
        let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &outline {
            let q = [p[0] * cos - p[1] * sin, p[0] * sin + p[1] * cos];
            for k in 0..2 {
                min[k] = min[k].min(q[k]);
                max[k] = max[k].max(q[k]);
            }
        }
        let size = [max[0] - min[0], max[1] - min[1]];
        if size[0] * size[1] < best.0 {
            best = (size[0] * size[1], angle, size);
        }
    }
    (best.1, best.2)
}

/// The direction along which the points reach furthest within their
/// smallest bounding rectangle, and how far.
pub(super) fn long_axis(points: &[P2]) -> (P2, f64) {
    let (angle, size) = smallest_rectangle(points);
    let angle = if size[1] > size[0] {
        angle + std::f64::consts::FRAC_PI_2
    } else {
        angle
    };
    ([angle.cos(), angle.sin()], size[0].max(size[1]))
}

/// Turn the island to its smallest bounding rectangle, wider than tall, with
/// its lower left corner at the origin. Returns its width and height.
fn lay_flat(points: &mut [P2]) -> P2 {
    let (angle, _) = smallest_rectangle(points);
    let (sin, cos) = (-angle).sin_cos();
    let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in points.iter_mut() {
        *p = [p[0] * cos - p[1] * sin, p[0] * sin + p[1] * cos];
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let size = [max[0] - min[0], max[1] - min[1]];
    for p in points.iter_mut() {
        *p = [p[0] - min[0], p[1] - min[1]];
        if size[1] > size[0] {
            // A quarter turn clockwise: (x, y) → (y, width − x).
            *p = [p[1], size[0] - p[0]];
        }
    }
    if size[1] > size[0] {
        [size[1], size[0]]
    } else {
        size
    }
}

/// Bits of rows of a bitmap, `words` per row.
struct Bits {
    words: usize,
    data: Vec<u64>,
}

impl Bits {
    fn new(width: usize, height: usize) -> Self {
        let words = width.div_ceil(64);
        Self {
            words,
            data: vec![0; words * height],
        }
    }

    fn row(&self, y: usize) -> &[u64] {
        &self.data[y * self.words..(y + 1) * self.words]
    }

    fn set(&mut self, x: usize, y: usize) {
        self.data[y * self.words + x / 64] |= 1 << (x % 64);
    }
}

/// `dst |= src` shifted towards higher bits by `shift` (lower when negative).
fn or_shifted(dst: &mut [u64], src: &[u64], shift: isize) {
    let words = src.len() as isize;
    let (whole, part) = (shift.div_euclid(64), shift.rem_euclid(64) as u32);
    for (i, d) in dst.iter_mut().enumerate() {
        let i = i as isize - whole;
        let low = if (0..words).contains(&i) {
            src[i as usize] << part
        } else {
            0
        };
        let high = if part > 0 && (0..words).contains(&(i - 1)) {
            src[(i - 1) as usize] >> (64 - part)
        } else {
            0
        };
        *d |= low | high;
    }
}

/// The pixels a chart covers at one scale and orientation, widened by the
/// padding, as runs per row.
struct Footprint {
    width: usize,
    height: usize,
    /// (row, first, last) of each run of covered pixels, by row.
    runs: Vec<(u32, u32, u32)>,
    /// The longest run, to skip rows without room for it.
    widest: (u32, u32, u32),
    pixels: usize,
}

/// The chart's pixel position of `p`: scaled, and turned counter-clockwise
/// by `turns` quarter turns inside its `size`.
fn place(p: P2, size: P2, scale: f64, turns: u8) -> P2 {
    let [w, h] = size;
    let q = match turns {
        1 => [h - p[1], p[0]],
        2 => [w - p[0], h - p[1]],
        3 => [p[1], w - p[0]],
        _ => p,
    };
    [q[0] * scale, q[1] * scale]
}

fn footprint(island: &Island, size: P2, scale: f64, grow: usize, turns: u8) -> Footprint {
    let extent = if turns % 2 == 1 {
        [size[1], size[0]]
    } else {
        size
    };
    let width = (extent[0] * scale) as usize + 1 + 2 * grow;
    let height = (extent[1] * scale) as usize + 1 + 2 * grow;
    let mut bits = Bits::new(width, height);
    let shift = grow as f64;
    let at = |v: u32| {
        let p = place(island.points[v as usize], size, scale, turns);
        [p[0] + shift, p[1] + shift]
    };
    let clamp = |v: f64, n: usize| (v.max(0.) as usize).min(n - 1);
    for t in &island.triangles {
        let [a, b, c] = t.map(at);
        let (x0, x1) = (
            clamp(a[0].min(b[0]).min(c[0]), width),
            clamp(a[0].max(b[0]).max(c[0]), width),
        );
        let (y0, y1) = (
            clamp(a[1].min(b[1]).min(c[1]), height),
            clamp(a[1].max(b[1]).max(c[1]), height),
        );
        let sign = orient(a, b, c).signum();
        for y in y0..=y1 {
            for x in x0..=x1 {
                // The pixel square overlaps the triangle unless it lies wholly
                // outside one of its edges.
                let inside = sign == 0.
                    || [(a, b), (b, c), (c, a)].iter().all(|&(p, q)| {
                        let n = [-(q[1] - p[1]) * sign, (q[0] - p[0]) * sign];
                        let cx = x as f64 + if n[0] > 0. { 1. } else { 0. };
                        let cy = y as f64 + if n[1] > 0. { 1. } else { 0. };
                        n[0] * (cx - p[0]) + n[1] * (cy - p[1]) >= 0.
                    });
                if inside {
                    bits.set(x, y);
                }
            }
        }
    }
    // Widen by `grow` pixels: across, then down.
    let mut across = Bits::new(width, height);
    for y in 0..height {
        let row = bits.row(y).to_vec();
        let out = &mut across.data[y * bits.words..(y + 1) * bits.words];
        for shift in -(grow as isize)..=grow as isize {
            or_shifted(out, &row, shift);
        }
    }
    let mut runs: Vec<(u32, u32, u32)> = Vec::new();
    let mut pixels = 0;
    let mut row = vec![0_u64; bits.words];
    for y in 0..height {
        row.iter_mut().for_each(|w| *w = 0);
        for k in y.saturating_sub(grow)..(y + grow + 1).min(height) {
            for (w, &v) in row.iter_mut().zip(across.row(k)) {
                *w |= v;
            }
        }
        let mut x = 0;
        while x < width {
            if row[x / 64] >> (x % 64) & 1 == 0 {
                x += 1;
                continue;
            }
            let first = x;
            while x < width && row[x / 64] >> (x % 64) & 1 == 1 {
                x += 1;
            }
            pixels += x - first;
            runs.push((y as u32, first as u32, x as u32 - 1));
        }
    }
    let widest = runs
        .iter()
        .copied()
        .max_by_key(|&(_, first, last)| last - first)
        .unwrap_or((0, 0, 0));
    Footprint {
        width,
        height,
        runs,
        widest,
        pixels,
    }
}

/// The square being filled, as rows of bits that grow downwards.
struct Atlas {
    width: usize,
    words: usize,
    data: Vec<u64>,
    /// Free pixels in each row.
    free: Vec<usize>,
}

impl Atlas {
    fn new(width: usize) -> Self {
        Self {
            width,
            words: width.div_ceil(64),
            data: Vec::new(),
            free: Vec::new(),
        }
    }

    fn rows(&self) -> usize {
        self.free.len()
    }

    /// The highest set pixel between `first` and `last` in row `y`.
    fn last_set(&self, y: usize, first: usize, last: usize) -> Option<usize> {
        let row = &self.data[y * self.words..(y + 1) * self.words];
        let (low, high) = (first / 64, last / 64);
        for w in (low..=high).rev() {
            let mut bits = row[w];
            if w == high && last % 64 != 63 {
                bits &= (1 << (last % 64 + 1)) - 1;
            }
            if w == low {
                bits &= !0 << (first % 64);
            }
            if bits != 0 {
                return Some(w * 64 + 63 - bits.leading_zeros() as usize);
            }
        }
        None
    }

    /// The lowest, then leftmost, spot where `fp` fits, or `None` when it is
    /// wider than the square.
    fn find(&self, fp: &Footprint) -> Option<(usize, usize)> {
        if fp.width > self.width {
            return None;
        }
        let rows = self.rows();
        let (wide_row, _, _) = fp.widest;
        let wide_len = (fp.widest.2 - fp.widest.1 + 1) as usize;
        for y in 0..=rows {
            let r = y + wide_row as usize;
            if r < rows && self.free[r] < wide_len {
                continue;
            }
            let mut x = 0;
            'scan: while x + fp.width <= self.width {
                for &(row, first, last) in &fp.runs {
                    let r = y + row as usize;
                    if r >= rows {
                        break;
                    }
                    if let Some(hit) = self.last_set(r, x + first as usize, x + last as usize) {
                        x = hit + 1 - first as usize;
                        continue 'scan;
                    }
                }
                return Some((x, y));
            }
        }
        Some((0, rows))
    }

    fn put(&mut self, fp: &Footprint, x: usize, y: usize) {
        let needed = y + fp.height;
        if needed > self.rows() {
            self.data.resize(needed * self.words, 0);
            self.free.resize(needed, self.width);
        }
        for &(row, first, last) in &fp.runs {
            let r = y + row as usize;
            for px in x + first as usize..=x + last as usize {
                self.data[r * self.words + px / 64] |= 1 << (px % 64);
            }
            self.free[r] -= (last - first + 1) as usize;
        }
    }
}

/// Where each island goes: its offset in pixels and its quarter turns.
type Layout = Vec<(usize, usize, u8)>;

/// How good a spot is, lowest best: top edge, then bottom edge, then left.
type Score = (usize, usize, usize);

/// Place every island at `scale`, or `None` if they do not fit the square.
fn attempt(
    islands: &[Island],
    sizes: &[P2],
    scale: f64,
    grow: usize,
    width: usize,
    control: &Control,
) -> Result<Option<Layout>, Failure> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(islands.len().max(1));
    let prints: Mutex<Vec<Option<[Footprint; 4]>>> =
        Mutex::new((0..islands.len()).map(|_| None).collect());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= islands.len() || control.cancelled() {
                        break;
                    }
                    let turns = [0, 1, 2, 3]
                        .map(|turns| footprint(&islands[i], sizes[i], scale, grow, turns));
                    if let Ok(mut prints) = prints.lock() {
                        prints[i] = Some(turns);
                    }
                }
            });
        }
    });
    control.check()?;
    let prints: Vec<[Footprint; 4]> = prints
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .collect::<Option<_>>()
        .ok_or(Failure::Cancelled)?;
    let mut order: Vec<usize> = (0..islands.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse((prints[i][0].pixels, prints[i][0].height)));
    let mut atlas = Atlas::new(width);
    let mut layout = vec![(0, 0, 0); islands.len()];
    for (n, i) in order.into_iter().enumerate() {
        if n % 64 == 63 {
            control.check()?;
        }
        let mut best: Option<(Score, (usize, usize, u8))> = None;
        for (turns, fp) in (0..4).zip(&prints[i]) {
            if let Some((x, y)) = atlas.find(fp) {
                let score = (y + fp.height, y, x);
                if best.is_none_or(|(s, _)| score < s) {
                    best = Some((score, (x, y, turns)));
                }
            }
        }
        let Some((_, (x, y, turns))) = best else {
            return Ok(None);
        };
        atlas.put(&prints[i][usize::from(turns)], x, y);
        if atlas.rows() > width {
            return Ok(None);
        }
        layout[i] = (x, y, turns);
    }
    Ok(Some(layout))
}

/// Pack `islands` into the unit square for a `resolution`-pixel texture with
/// `padding` pixels between charts, replacing their points with UVs.
pub(super) fn pack(
    islands: &mut [Island],
    resolution: u32,
    padding: u32,
    control: &Control,
) -> Result<Packed, Failure> {
    let width = resolution.max(16) as usize;
    let sizes: Vec<P2> = islands
        .iter_mut()
        .map(|i| lay_flat(&mut i.points))
        .collect();
    let total: f64 = islands.iter().map(|i| i.area).sum();
    if islands.is_empty() || total.is_nan() || total <= 0. {
        return Ok(Packed {
            coverage: 0.,
            padding,
        });
    }
    let mut grow = (padding as usize).div_ceil(2);
    loop {
        // Charts can at most fill the square.
        let top = width as f64 / total.sqrt();
        let mut fits: Option<(f64, Layout)> = None;
        let mut fails = top;
        let mut scale = top * 0.8;
        for _ in 0..18 {
            match attempt(islands, &sizes, scale, grow, width, control)? {
                Some(layout) => {
                    if fits.as_ref().is_none_or(|(s, _)| scale > *s) {
                        fits = Some((scale, layout));
                    }
                }
                None => fails = fails.min(scale),
            }
            match &fits {
                Some((good, _)) => {
                    if fails / good < 1.01 {
                        break;
                    }
                    scale = (good * fails).sqrt();
                }
                None => scale *= 0.6,
            }
        }
        if let Some((scale, layout)) = fits {
            let shift = grow as f64;
            for ((island, &size), &(x, y, turns)) in islands.iter_mut().zip(&sizes).zip(&layout) {
                for p in &mut island.points {
                    let q = place(*p, size, scale, turns);
                    *p = [
                        (x as f64 + shift + q[0]) / width as f64,
                        (y as f64 + shift + q[1]) / width as f64,
                    ];
                }
            }
            return Ok(Packed {
                coverage: total * scale * scale / (width * width) as f64,
                padding: 2 * grow as u32,
            });
        }
        // So many charts that even their padding does not fit: narrow it.
        if grow == 0 {
            return Err(Failure::Invalid(
                "The charts do not fit the UV square at this texture size. Raise the texture size or the chart angle."
                    .into(),
            ));
        }
        grow -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn square(x: f64, y: f64, w: f64, h: f64) -> Island {
        Island {
            points: vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            area: w * h,
        }
    }

    /// Covered pixels of each island at `resolution`, to check they never
    /// share one.
    fn coverage(islands: &[Island], resolution: usize) -> Vec<Vec<bool>> {
        islands
            .iter()
            .map(|island| {
                let mut grid = vec![false; resolution * resolution];
                let at = |v: u32| island.points[v as usize].map(|c| c * resolution as f64);
                for t in &island.triangles {
                    let [a, b, c] = t.map(at);
                    for y in 0..resolution {
                        for x in 0..resolution {
                            let p = [x as f64 + 0.5, y as f64 + 0.5];
                            let (d1, d2, d3) = (orient(a, b, p), orient(b, c, p), orient(c, a, p));
                            if (d1 >= 0. && d2 >= 0. && d3 >= 0.)
                                || (d1 <= 0. && d2 <= 0. && d3 <= 0.)
                            {
                                grid[y * resolution + x] = true;
                            }
                        }
                    }
                }
                grid
            })
            .collect()
    }

    #[test]
    fn rectangles_fill_the_square_without_touching() {
        let cancel = AtomicBool::new(false);
        let control = Control::quiet(&cancel);
        let mut islands: Vec<Island> = (0..30)
            .map(|i| square(i as f64 * 3., 0., 1. + (i % 4) as f64, 0.5 + (i % 3) as f64))
            .collect();
        let areas: Vec<f64> = islands.iter().map(|i| i.area).collect();
        let packed = pack(&mut islands, 256, 4, &control).unwrap();
        assert_eq!(packed.padding, 4);
        assert!(packed.coverage > 0.6, "coverage {}", packed.coverage);
        // Every chart keeps its shape at one shared scale.
        let scales: Vec<f64> = islands
            .iter()
            .zip(&areas)
            .map(|(island, area)| {
                for p in &island.points {
                    assert!(
                        (0. ..=1.).contains(&p[0]) && (0. ..=1.).contains(&p[1]),
                        "{p:?}"
                    );
                }
                let [a, b, c, d] = [0, 1, 2, 3].map(|v| island.points[v]);
                0.5 * (orient(a, b, c) + orient(a, c, d)).abs() / area
            })
            .collect();
        assert!(scales.iter().all(|s| (s / scales[0] - 1.).abs() < 1e-9));
        let grids = coverage(&islands, 256);
        for i in 0..grids.len() {
            for j in i + 1..grids.len() {
                assert!(
                    !grids[i].iter().zip(&grids[j]).any(|(a, b)| *a && *b),
                    "islands {i} and {j} overlap"
                );
            }
        }
    }

    #[test]
    fn charts_lie_along_their_smallest_rectangle() {
        let mut points = vec![[0., 0.], [1., 0.], [1., 5.], [0., 5.]];
        assert_eq!(lay_flat(&mut points), [5., 1.]);
        // A rotated rectangle is turned back square to the axes.
        let (sin, cos) = 0.4_f64.sin_cos();
        let mut tilted: Vec<P2> = [[0., 0.], [3., 0.], [3., 1.], [0., 1.]]
            .iter()
            .map(|p| [p[0] * cos - p[1] * sin, p[0] * sin + p[1] * cos])
            .collect();
        let size = lay_flat(&mut tilted);
        assert!(
            (size[0] - 3.).abs() < 1e-9 && (size[1] - 1.).abs() < 1e-9,
            "{size:?}"
        );
    }

    #[test]
    fn too_many_charts_for_the_padding_narrow_it() {
        let cancel = AtomicBool::new(false);
        let control = Control::quiet(&cancel);
        let mut islands: Vec<Island> = (0..400).map(|i| square(i as f64, 0., 1., 1.)).collect();
        let packed = pack(&mut islands, 32, 8, &control).unwrap();
        assert!(packed.padding < 8);
    }
}
