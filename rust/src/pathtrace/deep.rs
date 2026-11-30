//! Deep scanline output for camera-visible point samples.
use super::*;
use crate::{denoise::Rect, render_job::Request};
use exr::prelude::*;
use std::io::{self, Seek, SeekFrom, Write};

#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub samples_per_pixel: usize,
    pub merge_tolerance: f32,
}

#[derive(Clone, Copy)]
struct Point {
    depth: f32,
    weight: f32,
    color: V3,
}

impl Point {
    fn merge(&mut self, point: Self) {
        let weight = self.weight + point.weight;
        self.depth += (point.depth - self.depth) * (point.weight / weight);
        self.weight = weight;
        self.color = add(self.color, point.color);
    }
}

fn merge(points: &mut Vec<Point>, settings: Settings) {
    points.sort_unstable_by(|a, b| a.depth.total_cmp(&b.depth));
    let mut groups = 0;
    for index in 0..points.len() {
        let point = points[index];
        if groups > 0
            && (groups == settings.samples_per_pixel
                || point.depth - points[groups - 1].depth <= settings.merge_tolerance)
        {
            points[groups - 1].merge(point);
        } else {
            points[groups] = point;
            groups += 1;
        }
    }
    points.truncate(groups);
}

fn write_header(
    writer: &mut impl Write,
    size: [usize; 2],
    region: Rect,
    settings: Settings,
) -> exr::error::Result<()> {
    use exr::meta::{BlockDescription, Requirements, header::Header};
    let channels = ["A", "B", "G", "R", "Z"]
        .into_iter()
        .map(|name| ChannelDescription::named(name, SampleType::F32))
        .collect();
    let mut header = Header::new("Deep".into(), Vec2(region.width, region.height), channels)
        .with_encoding(
            Compression::Uncompressed,
            BlockDescription::ScanLines,
            LineOrder::Increasing,
        )
        .with_display_window(IntegerBounds::from_dimensions(Vec2(size[0], size[1])))
        .with_position(Vec2(region.x as i32, region.y as i32));
    header.deep = true;
    header.deep_data_version = Some(1);
    header.max_samples_per_pixel = Some(settings.samples_per_pixel);
    writer.write_all(&20000630_u32.to_le_bytes())?;
    Requirements {
        file_format_version: 2,
        is_single_layer_and_tiled: false,
        has_long_names: false,
        has_deep_data: true,
        has_multiple_layers: false,
    }
    .write(writer)?;
    for (name, value) in header.all_named_attributes() {
        use exr::meta::attribute::{self, AttributeValue, BlockType};
        let value = if name == b"type" {
            AttributeValue::BlockType(BlockType::DeepScanLine)
        } else {
            value
        };
        attribute::write(name, &value, writer)?;
    }
    writer.write_all(&[0])?;
    Ok(())
}

fn write_row(
    writer: &mut impl Write,
    y: usize,
    pixels: &[Vec<Point>],
    samples: u32,
) -> io::Result<()> {
    let points: usize = pixels.iter().map(Vec::len).sum();
    let bytes = (points * 5 * size_of::<f32>()) as u64;
    writer.write_all(&(y as i32).to_le_bytes())?;
    writer.write_all(&((pixels.len() * size_of::<u32>()) as u64).to_le_bytes())?;
    writer.write_all(&bytes.to_le_bytes())?;
    writer.write_all(&bytes.to_le_bytes())?;
    let mut running = 0_u32;
    for pixel in pixels {
        running += pixel.len() as u32;
        writer.write_all(&running.to_le_bytes())?;
    }
    for channel in 0..5 {
        for pixel in pixels {
            let mut remaining = samples as f32;
            for point in pixel {
                // Deep compositing uses over. Convert subpixel coverage into conditional opacity
                // so flattening restores the box-filtered sum of the independent camera rays.
                let value = match channel {
                    0 => (point.weight / remaining).clamp(0., 1.),
                    1..=3 => point.color[3 - channel] / remaining,
                    _ => point.depth,
                };
                writer.write_all(&value.to_le_bytes())?;
                remaining = (remaining - point.weight).max(1e-6);
            }
        }
    }
    Ok(())
}

pub(crate) fn render(
    mut writer: impl Write + Seek,
    request: &Request,
    scene: &TraceScene,
    motion: &[(TraceScene, RenderOptions)],
    settings: Settings,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize),
) -> exr::error::Result<Option<ColorImage>> {
    let region = request.output_rect();
    let frame = CameraFrame::new(&request.camera, &request.options, request.size);
    let motion_frames: Vec<_> = motion
        .iter()
        .map(|(scene, options)| {
            (
                scene,
                CameraFrame::new(&request.camera, options, request.size),
            )
        })
        .collect();
    let mut flattened = Vec::with_capacity(region.width * region.height);
    let mut rows = Vec::with_capacity(region.height);
    let mut pixels = vec![Vec::<Point>::new(); region.width];
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(16));
    let chunk_size = region.width.div_ceil(workers);
    write_header(&mut writer, request.size, region, settings)?;
    let offset_table = writer.stream_position()?;
    writer.write_all(&vec![0; region.height * 8])?;

    let mut options = request.options.clone();
    options.environment_background = false;
    options.transparent = true;
    options.post_process = Default::default();
    // The renderer works in a normalized world. EXR depth and merge distances use scene units.
    let mut normalized_settings = settings;
    normalized_settings.merge_tolerance *= scene.scene_scale;
    for y in region.y..region.y + region.height {
        if !request.checkpoint(cancel) {
            return Ok(None);
        }
        let complete = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (part, chunk) in pixels.chunks_mut(chunk_size).enumerate() {
                let frame = &frame;
                let motion = &motion_frames;
                let options = &options;
                handles.push(scope.spawn(move || {
                    let mut points = Vec::new();
                    for (offset, pixel) in chunk.iter_mut().enumerate() {
                        points.clear();
                        let x = region.x + part * chunk_size + offset;
                        let index = y * request.size[0] + x;
                        for sample in 0..request.samples {
                            if sample % 16 == 0 && cancel.load(Ordering::Relaxed) {
                                return false;
                            }
                            let (scene, frame) = if motion.is_empty() {
                                (scene, frame)
                            } else {
                                let (scene, frame) = &motion[sample as usize % motion.len()];
                                (*scene, frame)
                            };
                            let mut rng = Rng::for_frame(index, sample, scene.frame_seed);
                            let [x, y] = frame.progressive_position(
                                index,
                                sample,
                                scene.frame_seed,
                                &mut rng,
                            );
                            let ray = frame.sample_ray(x, y, &mut rng);
                            let mut visibility_rng = rng.clone();
                            if options.transport.spectrum != crate::viewport::Spectrum::Rgb {
                                visibility_rng.next();
                            }
                            let Some(hit) = scene.hit_filtered(
                                ray,
                                f32::INFINITY,
                                true,
                                true,
                                Some(&mut visibility_rng),
                            ) else {
                                continue;
                            };
                            let [r, g, b, a] = scene
                                .trace(ray, frame, options, request.bounces, &mut rng)
                                .beauty;
                            if a > 0. {
                                points.push(Point {
                                    depth: hit.distance,
                                    weight: a,
                                    color: [r, g, b],
                                });
                            }
                        }
                        merge(&mut points, normalized_settings);
                        pixel.clear();
                        pixel.extend(points.iter().map(|point| Point {
                            depth: point.depth / scene.scene_scale,
                            ..*point
                        }));
                    }
                    true
                }));
            }
            // `&`, not `all`, so every worker is joined even after one fails.
            handles
                .into_iter()
                .fold(true, |ok, handle| handle.join().unwrap_or(false) & ok)
        });
        if !complete {
            return Ok(None);
        }
        for pixel in &pixels {
            let (color, coverage) = pixel.iter().fold(([0.; 3], 0.), |(color, weight), point| {
                (add(color, point.color), weight + point.weight)
            });
            flattened.push(FilmPixel {
                beauty: [color[0], color[1], color[2], coverage],
                ..Default::default()
            });
        }
        rows.push(writer.stream_position()?);
        write_row(&mut writer, y, &pixels, request.samples)?;
        progress(y - region.y + 1);
    }
    writer.seek(SeekFrom::Start(offset_table))?;
    for offset in rows {
        writer.write_all(&offset.to_le_bytes())?;
    }
    writer.flush()?;
    let film = Film::from_tile(request.size, region, request.samples, flattened);
    Ok(Some(film.image(&options)))
}
