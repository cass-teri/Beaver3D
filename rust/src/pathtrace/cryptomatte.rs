//! Box-filtered first-hit object and material mattes.
use super::*;
use crate::{denoise::Rect, render_job::Request};
use std::{cmp::Reverse, collections::BTreeMap};

pub(crate) struct Matte {
    pub name: &'static str,
    pub manifest: BTreeMap<String, String>,
    pub pixels: Vec<[f32; 4]>,
}

pub(crate) fn hash(name: &str) -> u32 {
    fn mix(value: u32) -> u32 {
        value
            .wrapping_mul(0xcc9e2d51)
            .rotate_left(15)
            .wrapping_mul(0x1b873593)
    }
    let bytes = name.as_bytes();
    let (words, remainder) = bytes.as_chunks::<4>();
    let mut hash = 0_u32;
    for &word in words {
        hash ^= mix(u32::from_le_bytes(word));
        hash = hash
            .rotate_left(13)
            .wrapping_mul(5)
            .wrapping_add(0xe6546b64);
    }
    let mut tail = [0; 4];
    tail[..remainder.len()].copy_from_slice(remainder);
    hash ^= mix(u32::from_le_bytes(tail));
    hash ^= bytes.len() as u32;
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85ebca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2ae35);
    hash ^ (hash >> 16)
}

fn matte_id(name: &str) -> u32 {
    let mut id = hash(name);
    if matches!((id >> 23) & 255, 0 | 255) {
        id ^= 1 << 23;
    }
    id
}

fn register(manifest: &mut BTreeMap<String, String>, name: String) -> u32 {
    let id = matte_id(&name);
    manifest.entry(name).or_insert_with(|| format!("{id:08x}"));
    id
}

fn rank(counts: &mut Vec<(u32, u32)>, samples: u32) -> [f32; 4] {
    counts.sort_unstable_by_key(|&(id, count)| (Reverse(count), id));
    let mut pixel = [0.; 4];
    for (pair, &(id, count)) in pixel.as_chunks_mut::<2>().0.iter_mut().zip(counts.iter()) {
        *pair = [f32::from_bits(id), count as f32 / samples as f32];
    }
    counts.clear();
    pixel
}

pub(crate) fn render(
    request: &Request,
    region: Rect,
    cancel: &AtomicBool,
) -> Result<Option<[Matte; 2]>, String> {
    let document = &request.document;
    let Some(scene) = TraceScene::new(document, request.assets.clone(), cancel) else {
        return Ok(None);
    };
    let Some(motion) = crate::render_job::prepare_motion(request, cancel)? else {
        return Ok(None);
    };
    let motion_frames: Vec<_> = motion
        .iter()
        .map(|(scene, options)| {
            (
                scene,
                CameraFrame::new(&request.camera, options, request.size),
            )
        })
        .collect();
    let frame = CameraFrame::new(&request.camera, &request.options, request.size);
    let mut objects = BTreeMap::new();
    let mut materials = BTreeMap::new();
    let (names, object_indices) = super::info::object_names(document);
    let object_ids: Vec<_> = names
        .into_iter()
        .map(|name| register(&mut objects, name))
        .collect();
    let layer = request
        .options
        .render_layer
        .as_deref()
        .map(matte_id)
        .filter(|layer| {
            object_indices
                .iter()
                .any(|&index| object_ids[index] == *layer)
        });
    let material_ids: Vec<_> = document
        .materials
        .iter()
        .enumerate()
        .map(|(index, material)| {
            let name = material["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Material {}", index + 1));
            register(&mut materials, name)
        })
        .collect();
    let mut pixels = vec![[[0.; 4]; 2]; region.width * region.height];
    let workers = std::thread::available_parallelism().map_or(1, |count| count.get());
    let chunk_size = pixels.len().div_ceil(workers).max(1);
    let frame_seed = request.sampling.frame_seed(document);
    let complete = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for (part, chunk) in pixels.chunks_mut(chunk_size).enumerate() {
            let scene = &scene;
            let frame = &frame;
            let motion = &motion_frames;
            let object_ids = &object_ids;
            let object_indices = &object_indices;
            let material_ids = &material_ids;
            workers.push(scope.spawn(move || {
                let mut counts = [Vec::new(), Vec::new()];
                for (offset, pixel) in chunk.iter_mut().enumerate() {
                    let local = part * chunk_size + offset;
                    let x = region.x + local % region.width;
                    let y = region.y + local / region.width;
                    let index = y * request.size[0] + x;
                    for sample in 0..request.samples {
                        if sample % 32 == 0 && cancel.load(Ordering::Relaxed) {
                            return false;
                        }
                        let (scene, frame) = if motion.is_empty() {
                            (scene, frame)
                        } else {
                            let (scene, frame) = &motion[sample as usize % motion.len()];
                            (*scene, frame)
                        };
                        let mut rng = Rng::for_frame(index, sample, frame_seed);
                        let [x, y] =
                            frame.progressive_position(index, sample, frame_seed, &mut rng);
                        let ray = frame.sample_ray(x, y, &mut rng);
                        if request.options.transport.spectrum != crate::viewport::Spectrum::Rgb {
                            rng.next();
                        }
                        let Some(hit) =
                            scene.hit_filtered(ray, f32::INFINITY, true, true, Some(&mut rng))
                        else {
                            continue;
                        };
                        let object = object_ids[object_indices[hit.triangle]];
                        if layer.is_some_and(|layer| layer != object) {
                            continue;
                        }
                        for (counts, id) in counts
                            .iter_mut()
                            .zip([object, material_ids[scene.triangles[hit.triangle].material]])
                        {
                            if let Some((_, count)) = counts.iter_mut().find(|(key, _)| *key == id)
                            {
                                *count += 1;
                            } else {
                                counts.push((id, 1));
                            }
                        }
                    }
                    *pixel = counts
                        .each_mut()
                        .map(|counts| rank(counts, request.samples));
                }
                true
            }));
        }
        // `&`, not `all`, so every worker is joined even after one fails.
        workers
            .into_iter()
            .fold(true, |ok, worker| worker.join().unwrap_or(false) & ok)
    });
    if !complete || cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let (object_pixels, material_pixels) = pixels
        .into_iter()
        .map(|[object, material]| (object, material))
        .unzip();
    Ok(Some([
        Matte {
            name: "CryptoObject",
            manifest: objects,
            pixels: object_pixels,
        },
        Matte {
            name: "CryptoMaterial",
            manifest: materials,
            pixels: material_pixels,
        },
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_the_spec_and_coverage_is_ranked() {
        assert_eq!(hash("torus"), 4053562365);
        assert_eq!(hash("равнина"), 2518896926);
        let mut counts = vec![(matte_id("torus"), 1), (matte_id("box"), 4)];
        let pixel = rank(&mut counts, 8);
        assert_eq!(pixel[0].to_bits(), matte_id("box"));
        assert_eq!(pixel[1], 0.5);
        assert_eq!(pixel[2].to_bits(), matte_id("torus"));
        assert_eq!(pixel[3], 0.125);
    }
}
