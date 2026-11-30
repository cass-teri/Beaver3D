//! Final-render tile scheduling over SSH stdio.
use crate::{
    assets::SceneAssets,
    denoise::{self, Rect},
    document::{Document, EnvironmentFile},
    pathtrace::{Film, FilmPixel, TraceScene, caustics, pmc},
    render_job::{self, DirectLightingRequest, Request, Sampling},
    viewport::{Camera, RenderOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

const HELLO: &[u8] = concat!("BEAVER-TILES/1 ", env!("BEAVER_RENDER_BUILD"), "\n").as_bytes();
const MAX_SNAPSHOT: usize = 512 * 1024 * 1024;
const MAX_EDGE: usize = 256;
const PIXEL_BYTES: usize = std::mem::size_of::<FilmPixel>();

struct Config {
    nodes: Vec<String>,
    edge: usize,
    bandwidth: usize,
    snapshot_limit: usize,
    timeout: Duration,
    cache: Option<PathBuf>,
}

pub(crate) fn enabled() -> bool {
    std::env::var("BEAVER_RENDER_NODES").is_ok_and(|nodes| !nodes.trim().is_empty())
}

impl Config {
    fn load() -> Result<Option<Self>, String> {
        let nodes = std::env::var("BEAVER_RENDER_NODES").unwrap_or_default();
        if nodes.trim().is_empty() {
            return Ok(None);
        }
        let mut hosts = Vec::new();
        for host in nodes.split(',').map(str::trim) {
            if host.is_empty()
                || host.starts_with('-')
                || !host
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"@._-".contains(&ch))
            {
                return Err(format!("Invalid SSH render node {host:?}"));
            }
            if !hosts.iter().any(|entry| entry == host) {
                hosts.push(host.to_owned());
            }
        }
        let number = |name, default, min, max| match std::env::var(name) {
            Ok(value) => value
                .parse::<usize>()
                .ok()
                .filter(|value| (min..=max).contains(value))
                .ok_or_else(|| format!("{name} must be between {min} and {max}")),
            Err(std::env::VarError::NotPresent) => Ok(default),
            Err(error) => Err(format!("{name}: {error}")),
        };
        if hosts.len() > 32 {
            return Err("Use at most 32 SSH render nodes".into());
        }
        Ok(Some(Self {
            nodes: hosts,
            edge: number("BEAVER_RENDER_TILE_EDGE", 64, 8, MAX_EDGE)?,
            // Zero disables pacing.
            bandwidth: number("BEAVER_RENDER_KIB_PER_SEC", 0, 0, 1_048_576)? * 1024,
            snapshot_limit: number("BEAVER_RENDER_SNAPSHOT_MIB", 512, 1, 512)? * 1024 * 1024,
            timeout: Duration::from_secs(
                number("BEAVER_RENDER_TIMEOUT_SECS", 300, 10, 86_400)? as u64
            ),
            cache: std::env::var_os("BEAVER_RENDER_CACHE")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
        }))
    }
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    document: &'a Document,
    environment: &'a Option<EnvironmentFile>,
    camera: &'a Camera,
    options: &'a RenderOptions,
    sampling: Sampling,
    direct: &'a Option<DirectLightingRequest>,
    pmc: Option<pmc::Settings>,
    caustics: Option<caustics::Settings>,
    size: [usize; 2],
    samples: u32,
    bounces: u32,
}

#[derive(Deserialize)]
struct Snapshot {
    document: Document,
    environment: Option<EnvironmentFile>,
    camera: Camera,
    options: RenderOptions,
    sampling: Sampling,
    direct: Option<DirectLightingRequest>,
    pmc: Option<pmc::Settings>,
    caustics: Option<caustics::Settings>,
    size: [usize; 2],
    samples: u32,
    bounces: u32,
}

impl Snapshot {
    fn into_request(mut self) -> Result<Request, String> {
        if self.size.iter().any(|n| !(1..=4096).contains(n))
            || !(1..=render_job::MAX_SAMPLES).contains(&self.samples)
            || !(1..=128).contains(&self.bounces)
            || self.sampling.chunk_edge > 4096
            || self.options.transport.neural_cache
        {
            return Err("Invalid distributed render settings".into());
        }
        self.document.environment = self.environment;
        self.document.validate()?;
        let assets = SceneAssets::new(&self.document);
        Ok(Request {
            pause: None,
            sampling: self.sampling,
            adaptive: None,
            info: None,
            direct_lighting: self.direct,
            pmc: self.pmc,
            gpu: None,
            denoise: denoise::Settings::default(),
            document: self.document,
            assets,
            camera: self.camera,
            options: self.options,
            size: self.size,
            region: None,
            samples: self.samples,
            bounces: self.bounces,
            full_render: true,
            caustics: self.caustics,
        })
    }
}

fn trace_tile(
    request: &Request,
    scene: &TraceScene,
    rect: Rect,
    cancel: &AtomicBool,
) -> Option<Film> {
    let mut film = Film::from_tile(
        request.size,
        rect,
        0,
        vec![FilmPixel::default(); rect.width * rect.height],
    );
    film.set_sampling(request.sampling);
    for _ in 0..request.samples {
        if !request.checkpoint(cancel) {
            return None;
        }
        if !film.add_sample(
            scene,
            &request.camera,
            &request.options,
            request.bounces,
            cancel,
        ) {
            return None;
        }
    }
    Some(film)
}

fn rect_wire(rect: Rect) -> [u8; 8] {
    let mut bytes = [0; 8];
    for (pair, value) in
        bytes
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip([rect.x, rect.y, rect.width, rect.height])
    {
        *pair = (value as u16).to_le_bytes();
    }
    bytes
}

fn read_rect(bytes: [u8; 8], [width, height]: [usize; 2]) -> io::Result<Rect> {
    let mut values = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair) as usize);
    let rect = Rect {
        x: values.next().unwrap(),
        y: values.next().unwrap(),
        width: values.next().unwrap(),
        height: values.next().unwrap(),
    };
    if !(1..=MAX_EDGE).contains(&rect.width)
        || !(1..=MAX_EDGE).contains(&rect.height)
        || rect.x + rect.width > width
        || rect.y + rect.height > height
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid render tile",
        ));
    }
    Ok(rect)
}

fn encode(pixels: &[FilmPixel]) -> Vec<u8> {
    pixels
        .iter()
        .flat_map(|pixel| {
            pixel
                .beauty
                .into_iter()
                .chain(pixel.transmission)
                .chain(pixel.base_moments)
                .flat_map(f32::to_le_bytes)
        })
        .collect()
}

fn assemble(frame: &mut [FilmPixel], width: usize, rect: Rect, bytes: &[u8]) {
    for (y, encoded) in bytes.chunks_exact(rect.width * PIXEL_BYTES).enumerate() {
        let start = (rect.y + y) * width + rect.x;
        for (pixel, values) in frame[start..start + rect.width]
            .iter_mut()
            .zip(encoded.as_chunks::<PIXEL_BYTES>().0)
        {
            for (dest, &value) in pixel
                .beauty
                .iter_mut()
                .chain(&mut pixel.transmission)
                .chain(&mut pixel.base_moments)
                .zip(values.as_chunks::<4>().0)
            {
                *dest = f32::from_le_bytes(value);
            }
        }
    }
}

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    output.write_all(HELLO)?;
    output.flush()?;
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if !(1..=MAX_SNAPSHOT).contains(&length) {
        return Err("Invalid render snapshot size".into());
    }
    let mut snapshot = vec![0; length];
    input.read_exact(&mut snapshot)?;
    let request = serde_json::from_slice::<Snapshot>(&snapshot)?.into_request()?;
    drop(snapshot);
    let cancel = AtomicBool::new(false);
    let scene =
        render_job::prepare_scene(&request, &cancel)?.ok_or("Scene preparation cancelled")?;
    while let Some(first) = input.by_ref().bytes().next().transpose()? {
        let mut bytes = [0; 8];
        bytes[0] = first;
        input.read_exact(&mut bytes[1..])?;
        let rect = read_rect(bytes, request.size)?;
        let film = trace_tile(&request, &scene, rect, &cancel).ok_or("Tile cancelled")?;
        output.write_all(&bytes)?;
        output.write_all(&encode(film.accumulation()))?;
        output.flush()?;
    }
    Ok(())
}

pub(crate) fn worker() -> Result<(), Box<dyn std::error::Error>> {
    serve(io::stdin().lock(), io::stdout().lock())
}

fn digest(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    hash.finish()
}

fn atomic_write(path: &Path, parts: &[&[u8]], replace: bool) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    for part in parts {
        file.write_all(part)?;
    }
    if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    }
    .map_err(|error| error.error)?;
    Ok(())
}

struct Cache(PathBuf);

impl Cache {
    fn open(dir: &Path, snapshot: &[u8]) -> io::Result<Self> {
        let name = format!("{}-{:016x}", env!("BEAVER_RENDER_BUILD"), digest(snapshot));
        let dir = dir.join(name);
        fs::create_dir_all(&dir)?;
        let manifest = dir.join("snapshot");
        match atomic_write(&manifest, &[snapshot], false) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let mut existing = fs::File::open(manifest)?;
                if existing.metadata()?.len() != snapshot.len() as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Cache key collision",
                    ));
                }
                let mut buffer = [0; 64 * 1024];
                for expected in snapshot.chunks(buffer.len()) {
                    let bytes = &mut buffer[..expected.len()];
                    existing.read_exact(bytes)?;
                    if bytes != expected {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Cache key collision",
                        ));
                    }
                }
            }
            Err(error) => return Err(error),
        }
        Ok(Self(dir))
    }

    fn path(&self, rect: Rect) -> PathBuf {
        self.0.join(format!(
            "{}-{}-{}-{}.tile",
            rect.x, rect.y, rect.width, rect.height
        ))
    }

    fn read(&self, rect: Rect) -> Option<Vec<u8>> {
        let mut file = fs::File::open(self.path(rect)).ok()?;
        let length = rect.width * rect.height * PIXEL_BYTES;
        if file.metadata().ok()?.len() != (length + 8) as u64 {
            return None;
        }
        let mut checksum = [0; 8];
        file.read_exact(&mut checksum).ok()?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes).ok()?;
        (digest(&bytes) == u64::from_le_bytes(checksum)).then_some(bytes)
    }

    fn write(&self, rect: Rect, bytes: &[u8]) {
        let _ = atomic_write(
            &self.path(rect),
            &[&digest(bytes).to_le_bytes(), bytes],
            true,
        );
    }
}

struct Transfer<'a> {
    bandwidth: usize,
    activity: &'a Mutex<Instant>,
    cancel: &'a AtomicBool,
}

impl Transfer<'_> {
    fn run(
        &self,
        length: usize,
        mut chunk: impl FnMut(std::ops::Range<usize>) -> io::Result<()>,
    ) -> io::Result<()> {
        let start = Instant::now();
        for offset in (0..length).step_by(64 * 1024) {
            let end = (offset + 64 * 1024).min(length);
            let delay = if self.bandwidth == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(end as f64 / self.bandwidth as f64)
            };
            loop {
                if self.cancel.load(Relaxed) {
                    return Err(io::Error::other("Render cancelled"));
                }
                *self.activity.lock().unwrap() = Instant::now();
                let remaining = delay.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(Duration::from_millis(100)));
            }
            chunk(offset..end)?;
        }
        *self.activity.lock().unwrap() = Instant::now();
        Ok(())
    }
}

fn on_node(
    request: &Request,
    host: &str,
    config: &Config,
    snapshot: &[u8],
    cancel: &AtomicBool,
    mut next: impl FnMut() -> Option<(usize, Rect)>,
    mut complete: impl FnMut(usize, Rect, &[u8]),
) -> io::Result<()> {
    let mut child = crate::process::background_command("ssh")
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=10",
        ])
        .args([host, "beaver3d-rust --render-worker"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let activity = Mutex::new(Instant::now());
    let activity = &activity;
    let transfer = Transfer {
        bandwidth: config.bandwidth,
        activity,
        cancel,
    };
    let (stop, stopped) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                stopped.recv_timeout(Duration::from_millis(100))
            {
                if request
                    .pause
                    .as_ref()
                    .is_some_and(|pause| pause.is_paused())
                {
                    *activity.lock().unwrap() = Instant::now();
                }
                if cancel.load(Relaxed) || activity.lock().unwrap().elapsed() >= config.timeout {
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
        let result = (|| {
            let mut hello = [0; HELLO.len()];
            output.read_exact(&mut hello)?;
            if hello != HELLO {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Render worker build mismatch",
                ));
            }
            input.write_all(&(snapshot.len() as u32).to_le_bytes())?;
            transfer.run(snapshot.len(), |range| input.write_all(&snapshot[range]))?;
            while let Some((index, rect)) = next() {
                let command = rect_wire(rect);
                *transfer.activity.lock().unwrap() = Instant::now();
                input.write_all(&command)?;
                let mut response = [0; 8];
                output.read_exact(&mut response)?;
                if response != command {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Unexpected render tile",
                    ));
                }
                let mut bytes = vec![0; rect.width * rect.height * PIXEL_BYTES];
                transfer.run(bytes.len(), |range| output.read_exact(&mut bytes[range]))?;
                complete(index, rect, &bytes);
            }
            Ok(())
        })();
        drop(input);
        let _ = stop.send(());
        result
    })
}

fn snapshot(request: &Request, limit: usize) -> Result<Vec<u8>, String> {
    struct BoundedBuffer {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl Write for BoundedBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit - self.bytes.len() {
                return Err(io::Error::other(
                    "Scene exceeds the distributed snapshot traffic limit",
                ));
            }
            self.bytes.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut buffer = BoundedBuffer {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(
        &mut buffer,
        &SnapshotRef {
            document: &request.document,
            environment: &request.document.environment,
            camera: &request.camera,
            options: &request.options,
            sampling: request.sampling,
            direct: &request.direct_lighting,
            pmc: request.pmc,
            caustics: request.caustics,
            size: request.size,
            samples: request.samples,
            bounces: request.bounces,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(buffer.bytes)
}

struct Frame {
    pixels: Vec<FilmPixel>,
    done: Vec<bool>,
    count: usize,
}

pub(crate) fn render(
    request: &Request,
    cancel: &AtomicBool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<Option<Film>, String> {
    let Some(config) = Config::load()? else {
        return Ok(None);
    };
    render_configured(request, cancel, progress, config)
}

fn render_configured(
    request: &Request,
    cancel: &AtomicBool,
    progress: impl Fn(usize, usize) + Sync,
    config: Config,
) -> Result<Option<Film>, String> {
    let snapshot = snapshot(request, config.snapshot_limit)?;
    let cache = config
        .cache
        .as_deref()
        .and_then(|dir| match Cache::open(dir, &snapshot) {
            Ok(cache) => Some(cache),
            Err(error) => {
                eprintln!("Distributed tile cache: {error}");
                None
            }
        });
    let [width, height] = request.size;
    let edge = config.edge;
    let region = request.trace_rect();
    let right = region.x + region.width;
    let bottom = region.y + region.height;
    let tiles: Vec<_> = (region.y..bottom)
        .step_by(edge)
        .flat_map(|y| {
            (region.x..right).step_by(edge).map(move |x| Rect {
                x,
                y,
                width: edge.min(right - x),
                height: edge.min(bottom - y),
            })
        })
        .collect();
    let frame = Mutex::new(Frame {
        pixels: vec![FilmPixel::default(); width * height],
        done: vec![false; tiles.len()],
        count: 0,
    });
    let record = |index, rect, bytes: &[u8]| {
        let mut frame = frame.lock().unwrap();
        assemble(&mut frame.pixels, width, rect, bytes);
        frame.done[index] = true;
        frame.count += 1;
        progress(frame.count, tiles.len());
    };
    progress(0, tiles.len());
    let mut pending = Vec::new();
    for (index, &rect) in tiles.iter().enumerate() {
        if !request.checkpoint(cancel) {
            return Ok(None);
        }
        if let Some(bytes) = cache.as_ref().and_then(|cache| cache.read(rect)) {
            record(index, rect, &bytes);
        } else {
            pending.push((index, rect));
        }
    }
    let complete = |index, rect, bytes: &[u8]| {
        if let Some(cache) = &cache {
            cache.write(rect, bytes);
        }
        record(index, rect, bytes);
    };
    let cursor = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (config, snapshot, pending, cursor) = (&config, &snapshot, &pending, &cursor);
        for host in config.nodes.iter().take(pending.len()) {
            scope.spawn(move || {
                let result = on_node(
                    request,
                    host,
                    config,
                    snapshot,
                    cancel,
                    || {
                        if !request.checkpoint(cancel) {
                            return None;
                        }
                        pending.get(cursor.fetch_add(1, Relaxed)).copied()
                    },
                    complete,
                );
                if let Err(error) = result {
                    eprintln!("Render node {host}: {error}");
                }
            });
        }
    });
    if cancel.load(Relaxed) {
        return Ok(None);
    }
    let missing: Vec<_> = pending
        .into_iter()
        .filter(|(index, _)| !frame.lock().unwrap().done[*index])
        .collect();
    if !missing.is_empty() {
        let Some(scene) = render_job::prepare_scene(request, cancel)? else {
            return Ok(None);
        };
        for (index, rect) in missing {
            let Some(tile) = trace_tile(request, &scene, rect, cancel) else {
                return Ok(None);
            };
            complete(index, rect, &encode(tile.accumulation()));
        }
    }
    let frame = frame.into_inner().unwrap();
    Ok(Some(Film::from_accumulation(
        request.size,
        request.samples,
        frame.pixels,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_job::tests::request;

    fn reference(request: &Request, cancel: &AtomicBool) -> Film {
        let scene = render_job::prepare_scene(request, cancel).unwrap().unwrap();
        trace_tile(request, &scene, Rect::full(request.size), cancel).unwrap()
    }

    #[test]
    fn worker_tiles_match_full_frame_with_environment_and_coherent_sampling() {
        let cancel = AtomicBool::new(false);
        let mut request = request();
        request.size = [19, 11];
        request.samples = 3;
        request.sampling.coherent_ratio = 0.65;
        request.sampling.static_noise = false;
        request.document.usd = Some(serde_json::json!({"time": 12.5}));
        request.document.environment = Some(crate::assets::studio_environment().unwrap());
        request.assets = SceneAssets::new(&request.document);
        request.options.environment_background = true;
        let snapshot = snapshot(&request, MAX_SNAPSHOT).unwrap();
        let rects = [
            Rect {
                x: 8,
                y: 0,
                width: 11,
                height: 11,
            },
            Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 11,
            },
        ];
        let mut input = Vec::new();
        input.extend((snapshot.len() as u32).to_le_bytes());
        input.extend(&snapshot);
        for rect in rects {
            input.extend(rect_wire(rect));
        }
        let mut output = Vec::new();
        serve(&input[..], &mut output).unwrap();
        let mut output = output.strip_prefix(HELLO).unwrap();
        let mut pixels = vec![FilmPixel::default(); 19 * 11];
        for rect in rects {
            output = output.strip_prefix(&rect_wire(rect)).unwrap();
            let (bytes, remaining) = output.split_at(rect.width * rect.height * PIXEL_BYTES);
            assemble(&mut pixels, 19, rect, bytes);
            output = remaining;
        }
        assert!(output.is_empty());
        assert_eq!(pixels, reference(&request, &cancel).accumulation());
    }

    #[test]
    fn local_recovery_replaces_corrupt_tiles_and_cache_is_snapshot_specific() {
        let cancel = AtomicBool::new(false);
        let request = request();
        let dir = tempfile::tempdir().unwrap();
        let render = || {
            render_configured(
                &request,
                &cancel,
                |_, _| {},
                Config {
                    nodes: Vec::new(),
                    edge: 8,
                    bandwidth: 0,
                    snapshot_limit: MAX_SNAPSHOT,
                    timeout: Duration::from_secs(10),
                    cache: Some(dir.path().into()),
                },
            )
            .unwrap()
            .unwrap()
        };
        let expected = reference(&request, &cancel);
        assert_eq!(render().accumulation(), expected.accumulation());
        let snapshot_bytes = snapshot(&request, MAX_SNAPSHOT).unwrap();
        let cache = Cache::open(dir.path(), &snapshot_bytes).unwrap();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        assert!(cache.read(rect).is_some());
        fs::write(cache.path(rect), vec![0; 8 + 64 * PIXEL_BYTES]).unwrap();
        assert!(cache.read(rect).is_none());
        assert_eq!(render().accumulation(), expected.accumulation());
        assert!(cache.read(rect).is_some());

        let mut changed = request;
        changed.camera.yaw += 0.1;
        let other = Cache::open(dir.path(), &snapshot(&changed, MAX_SNAPSHOT).unwrap()).unwrap();
        assert!(other.read(rect).is_none());
        assert!(snapshot(&changed, 128).is_err());
    }

    #[test]
    fn invalid_wire_rectangles_are_rejected() {
        assert!(read_rect(rect_wire(Rect::full([0, 1])), [24, 24]).is_err());
        assert!(read_rect(rect_wire(Rect::full([25, 24])), [24, 24]).is_err());
        assert!(read_rect(rect_wire(Rect::full([MAX_EDGE + 1, 1])), [4096, 4096]).is_err());
    }
}
