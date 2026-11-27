//! Tile-local GPU residency. Virtual page IDs follow the original packed indices
//! so replay preserves BVH traversal, texture filtering, and sample seeds.
use super::*;

const TRIANGLES_PER_PAGE: usize = 1024;
const WORDS_PER_PAGE: usize = 32_768;
const TRIANGLE_PAGE_BYTES: u64 = (TRIANGLES_PER_PAGE * size_of::<GpuTriangle>()) as u64;
const TEXEL_PAGE_BYTES: u64 = WORDS_PER_PAGE as u64 * WORD_BYTES;
pub(super) const TABLE_START: u64 = (textures::LUT_LEN * size_of::<[f32; 4]>()) as u64;

pub(super) struct Pages {
    triangle_count: usize,
    triangle_slots: usize,
    texel_slots: usize,
    entries: Vec<[f32; 4]>,
    next_triangle: usize,
    next_texel: usize,
    image_ends: Vec<usize>,
}

impl Pages {
    pub(super) fn new(scene: &PackedScene<'_>, budget: u64, binding: u64) -> Result<Self, String> {
        let triangle_count = scene.triangles.len().div_ceil(TRIANGLES_PER_PAGE);
        let texel_count =
            (scene.image_bytes as usize / WORD_BYTES as usize).div_ceil(WORDS_PER_PAGE);
        let table_bytes = ((triangle_count + texel_count) * size_of::<[f32; 4]>()) as u64;
        if TABLE_START + table_bytes > binding {
            return Err("GPU scene page table exceeds the storage binding limit".into());
        }
        let budget = budget.saturating_sub(table_bytes);
        let triangle_bytes = (triangle_count as u64 * TRIANGLE_PAGE_BYTES).min(binding);
        let texel_bytes = (texel_count as u64 * TEXEL_PAGE_BYTES).min(binding);
        let prefer_triangles = ((budget / 2).max(budget.saturating_sub(texel_bytes))
            / TRIANGLE_PAGE_BYTES
            * TRIANGLE_PAGE_BYTES)
            .min(triangle_bytes / TRIANGLE_PAGE_BYTES * TRIANGLE_PAGE_BYTES);
        let texel_slots =
            (budget.saturating_sub(prefer_triangles).min(texel_bytes) / TEXEL_PAGE_BYTES) as usize;
        let triangle_slots = (budget
            .saturating_sub(texel_slots as u64 * TEXEL_PAGE_BYTES)
            .min(triangle_bytes)
            / TRIANGLE_PAGE_BYTES) as usize;
        if triangle_slots == 0 || texel_slots == 0 {
            return Err("GPU budget cannot fit the scene page table and minimum page cache".into());
        }
        let image_ends = scene
            .images
            .iter()
            .zip(&scene.image_formats)
            .scan(0, |end, (image, format)| {
                *end += format.words(image.texel_count());
                Some(*end)
            })
            .collect();
        Ok(Self {
            triangle_count,
            triangle_slots,
            texel_slots,
            entries: vec![[0.; 4]; triangle_count + texel_count],
            next_triangle: 0,
            next_texel: 0,
            image_ends,
        })
    }

    pub(super) fn triangle_bytes(&self) -> u64 {
        self.triangle_slots as u64 * TRIANGLE_PAGE_BYTES
    }

    pub(super) fn image_bytes(&self) -> u64 {
        self.texel_slots as u64 * TEXEL_PAGE_BYTES
    }

    pub(super) fn table_len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn texture_table_offset(&self) -> u32 {
        (textures::LUT_LEN + self.triangle_count) as u32
    }

    pub(super) fn reset(&mut self, queue: &wgpu::Queue, table: &wgpu::Buffer) {
        self.entries.fill([0.; 4]);
        self.next_triangle = 0;
        self.next_texel = 0;
        queue.write_buffer(table, TABLE_START, bytemuck::cast_slice(&self.entries));
    }

    pub(super) fn load(
        &mut self,
        faults: &[FilmPixel],
        scene: &PackedScene<'_>,
        queue: &wgpu::Queue,
        triangles: &wgpu::Buffer,
        images: &wgpu::Buffer,
        table: &wgpu::Buffer,
    ) -> Result<bool, String> {
        let requested: std::collections::BTreeSet<_> = faults
            .iter()
            .filter(|fault| fault.beauty[0] != 0.)
            .map(|fault| fault.beauty[0] as usize - 1)
            .collect();
        if requested.is_empty() {
            return Ok(false);
        }
        for &page in &requested {
            match self.entries.get(page) {
                None => return Err("Invalid GPU scene page request".into()),
                Some(entry) if entry[0] != 0. => {
                    return Err("GPU scene paging replay requested a resident page".into());
                }
                _ => {}
            }
        }
        let triangle_requests = requested.range(..self.triangle_count).count();
        if triangle_requests > self.triangle_slots - self.next_triangle {
            return Err("GPU triangle page cache cannot fit this tile's working set".into());
        }
        if requested.len() - triangle_requests > self.texel_slots - self.next_texel {
            return Err("GPU texture page cache cannot fit this tile's working set".into());
        }
        for page in requested {
            let slot = if page < self.triangle_count {
                let slot = self.next_triangle;
                self.next_triangle += 1;
                let start = page * TRIANGLES_PER_PAGE;
                let end = (start + TRIANGLES_PER_PAGE).min(scene.triangles.len());
                queue.write_buffer(
                    triangles,
                    slot as u64 * TRIANGLE_PAGE_BYTES,
                    bytemuck::cast_slice(&scene.triangles[start..end]),
                );
                slot
            } else {
                let slot = self.next_texel;
                self.next_texel += 1;
                let mut start = (page - self.triangle_count) * WORDS_PER_PAGE;
                let end =
                    (start + WORDS_PER_PAGE).min(self.image_ends.last().copied().unwrap_or(0));
                let mut offset = slot as u64 * TEXEL_PAGE_BYTES;
                for (index, &image_end) in self
                    .image_ends
                    .iter()
                    .enumerate()
                    .skip(self.image_ends.partition_point(|&end| end <= start))
                {
                    if start >= end {
                        break;
                    }
                    let image = &scene.images[index];
                    let format = scene.image_formats[index];
                    let image_start = image_end - format.words(image.texel_count());
                    let chunk_end = image_end.min(end);
                    let pixels = format.pack(image, start - image_start..chunk_end - image_start);
                    queue.write_buffer(images, offset, bytemuck::cast_slice(&pixels));
                    offset += (chunk_end - start) as u64 * WORD_BYTES;
                    start = chunk_end;
                }
                slot
            };
            self.entries[page] = [(slot + 1) as f32, 0., 0., 0.];
        }
        queue.write_buffer(table, TABLE_START, bytemuck::cast_slice(&self.entries));
        Ok(true)
    }
}
