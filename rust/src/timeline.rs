//! Multi-track FBX timeline. One playhead drives every unmuted animation
//! source. Each track evaluates off the UI thread, coalescing fast scrubs to
//! the most recent requested frame. A replaced source cannot publish old poses.
use super::*;
use fbx::animation::{Animation, KeySummary};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

mod console;

struct FrameJob {
    clip: Animation,
    take: usize,
    frame: f64,
    receiver: mpsc::Receiver<Result<Vec<Triangle>, String>>,
}

/// Playback state for one entry of `Document::animations`.
struct Track {
    /// Identity of the FBX source this state belongs to.
    source: usize,
    /// Latest requested `(take, frame)` that has not been displayed yet.
    target: Option<(usize, f64)>,
    job: Option<FrameJob>,
    /// Muted tracks hold their pose while the playhead moves.
    muted: bool,
    /// When any track is soloed, only soloed tracks follow the playhead.
    solo: bool,
    expanded: bool,
}

impl Track {
    fn new(source: usize) -> Self {
        Self {
            source,
            target: None,
            job: None,
            muted: false,
            solo: false,
            expanded: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Repeat {
    Once,
    Loop,
    PingPong,
}

enum Keys {
    Pending(mpsc::Receiver<Result<KeySummary, String>>),
    Ready(Arc<KeySummary>),
    Failed,
}

pub(crate) struct Timeline {
    tracks: Vec<Track>,
    /// The track that sets the frame rate, ruler and render range.
    selected: usize,
    pub playing: bool,
    reverse: bool,
    repeat: Repeat,
    speed: f64,
    clock: Option<Instant>,
    /// Playhead in frames of the selected track.
    frame: f64,
    /// Frame rate of `frame`; zero until the first animation is seen.
    fps: f64,
    range_for: Option<(usize, usize)>,
    /// Render and playback range (In/Out), in selected-track frames.
    start: i64,
    end: i64,
    step: u32,
    exr: bool,
    render_when_ready: bool,
    /// The sequence being rendered, for progress on the ruler.
    rendering: Option<(i64, i64, u32)>,
    keys: HashMap<(usize, usize), Keys>,
    view: console::View,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            selected: 0,
            playing: false,
            reverse: false,
            repeat: Repeat::Loop,
            speed: 1.,
            clock: None,
            frame: 0.,
            fps: 0.,
            range_for: None,
            start: 0,
            end: 0,
            step: 1,
            exr: false,
            render_when_ready: false,
            rendering: None,
            keys: HashMap::new(),
            view: Default::default(),
        }
    }
}

fn source_id(clip: &Animation) -> usize {
    Arc::as_ptr(&clip.source) as *const () as usize
}

/// Move the playhead by `delta` frames (always positive) within `lo..=hi`.
/// Returns the new frame and whether playback continues.
fn advance(
    frame: f64,
    delta: f64,
    lo: f64,
    hi: f64,
    repeat: Repeat,
    reverse: &mut bool,
) -> (f64, bool) {
    let span = hi - lo;
    if span <= 0. || !delta.is_finite() {
        return (lo, false);
    }
    match repeat {
        Repeat::Once => {
            let next = if *reverse {
                frame - delta
            } else {
                frame + delta
            };
            if !*reverse && next >= hi {
                (hi, false)
            } else if *reverse && next <= lo {
                (lo, false)
            } else {
                (next.clamp(lo, hi), true)
            }
        }
        Repeat::Loop => {
            let next = if *reverse {
                frame - delta
            } else {
                frame + delta
            };
            (lo + (next - lo).rem_euclid(span), true)
        }
        Repeat::PingPong => {
            // Unfold the bounce into one forward line with period 2 * span.
            let offset = (frame - lo).clamp(0., span);
            let unfolded = if *reverse { 2. * span - offset } else { offset } + delta;
            let phase = unfolded.rem_euclid(2. * span);
            *reverse = phase > span;
            (
                if *reverse {
                    lo + 2. * span - phase
                } else {
                    lo + phase
                },
                true,
            )
        }
    }
}

impl BeaverApp {
    pub(crate) fn pause_animation(&mut self) {
        let timeline = &mut self.timeline;
        timeline.playing = false;
        timeline.clock = None;
        timeline.render_when_ready = false;
        for track in &mut timeline.tracks {
            track.target = None;
            track.job = None;
        }
    }

    pub(crate) fn timeline_busy(&self) -> bool {
        self.timeline
            .tracks
            .iter()
            .any(|t| t.target.is_some() || t.job.is_some())
    }

    pub(crate) fn prepare_animation_still_render(&mut self) -> bool {
        self.timeline.playing = false;
        self.timeline.clock = None;
        if self.timeline_busy() {
            self.timeline.render_when_ready = true;
            self.status = "Preparing the selected animation frame for rendering…".into();
            false
        } else {
            true
        }
    }

    /// Match track state to the document's animations. Replaced sources get
    /// fresh state; the playhead follows a replaced selected track.
    fn sync_tracks(&mut self) {
        let clips = &self.doc.animations;
        let timeline = &mut self.timeline;
        if clips.is_empty() {
            timeline.tracks.clear();
            timeline.keys.clear();
            return;
        }
        timeline.tracks.truncate(clips.len());
        timeline.selected = timeline.selected.min(clips.len() - 1);
        let mut selected_replaced = false;
        for (i, clip) in clips.iter().enumerate() {
            let id = source_id(clip);
            match timeline.tracks.get_mut(i) {
                Some(track) if track.source == id => {}
                Some(track) => {
                    *track = Track::new(id);
                    selected_replaced |= i == timeline.selected;
                }
                None => timeline.tracks.push(Track::new(id)),
            }
        }
        let clip = &clips[timeline.selected];
        if timeline.fps <= 0. || selected_replaced {
            timeline.frame = clip.frame;
            timeline.view.fit = true;
        } else if timeline.fps != clip.fps {
            timeline.frame = timeline.frame / timeline.fps * clip.fps;
            timeline.view.fit = true;
        }
        timeline.fps = clip.fps;
        let take = timeline.tracks[timeline.selected]
            .target
            .map_or(clip.take, |(take, _)| take);
        if timeline.range_for != Some((source_id(clip), take))
            && let Ok((start, end)) = clip.range(take)
        {
            timeline.range_for = Some((source_id(clip), take));
            timeline.start = start.ceil() as i64;
            timeline.end = (end.floor() as i64).max(timeline.start);
            timeline.view.fit = true;
        }
        let tracks = &timeline.tracks;
        timeline
            .keys
            .retain(|(source, _), _| tracks.iter().any(|t| t.source == *source));
    }

    /// The pose a track shows or is about to show.
    fn track_pose(&self, index: usize) -> (usize, f64) {
        let track = &self.timeline.tracks[index];
        let clip = &self.doc.animations[index];
        track
            .target
            .or(track.job.as_ref().map(|job| (job.take, job.frame)))
            .unwrap_or((clip.take, clip.frame))
    }

    fn track_follows_playhead(&self, index: usize) -> bool {
        let tracks = &self.timeline.tracks;
        let solo = tracks.iter().any(|t| t.solo);
        let track = &tracks[index];
        !track.muted && (!solo || track.solo)
    }

    /// Convert a playhead frame into a track's own frame numbers.
    fn local_frame(&self, index: usize, frame: f64) -> f64 {
        if index == self.timeline.selected {
            frame
        } else {
            frame / self.timeline.fps * self.doc.animations[index].fps
        }
    }

    /// Ask a track to show `(take, frame)`, unless it already shows or is
    /// evaluating exactly that pose.
    fn request_pose(&mut self, index: usize, take: usize, frame: f64) {
        let clip = &self.doc.animations[index];
        let track = &mut self.timeline.tracks[index];
        let current = track
            .job
            .as_ref()
            .map_or((clip.take, clip.frame), |job| (job.take, job.frame));
        if track.target.is_none() && current == (take, frame) {
            return;
        }
        track.target = Some((take, frame));
    }

    fn follow_playhead(&mut self, index: usize) {
        let (take, _) = self.track_pose(index);
        let Ok((start, end)) = self.doc.animations[index].range(take) else {
            return;
        };
        let frame = self
            .local_frame(index, self.timeline.frame)
            .clamp(start, end);
        self.request_pose(index, take, frame);
    }

    /// Move the playhead and every track that follows it.
    pub(crate) fn seek_animation(&mut self, frame: f64) {
        if !frame.is_finite() {
            return;
        }
        self.timeline.frame = frame;
        for index in 0..self.timeline.tracks.len() {
            if self.track_follows_playhead(index) {
                self.follow_playhead(index);
            }
        }
    }

    /// The span covered by every track's current take, in playhead frames.
    fn timeline_extent(&self) -> (f64, f64) {
        let mut extent = (self.timeline.start as f64, self.timeline.end as f64);
        for index in 0..self.timeline.tracks.len() {
            let clip = &self.doc.animations[index];
            if let Ok((start, end)) = clip.range(self.track_pose(index).0) {
                let scale = if index == self.timeline.selected {
                    1.
                } else {
                    self.timeline.fps / clip.fps
                };
                extent.0 = extent.0.min(start * scale);
                extent.1 = extent.1.max(end * scale);
            }
        }
        extent
    }

    fn scrub_animation(&mut self, frame: f64) {
        self.timeline.playing = false;
        self.timeline.clock = None;
        let (lo, hi) = self.timeline_extent();
        self.seek_animation(frame.clamp(lo, hi));
    }

    fn step_animation(&mut self, frames: i64) {
        let frame = self.timeline.frame;
        let next = if frames > 0 {
            frame.floor() + frames as f64
        } else {
            frame.ceil() + frames as f64
        };
        self.scrub_animation(next);
    }

    fn toggle_playback(&mut self, reverse: bool) {
        let timeline = &mut self.timeline;
        if timeline.playing && timeline.reverse == reverse {
            timeline.playing = false;
            timeline.clock = None;
            return;
        }
        timeline.playing = true;
        timeline.reverse = reverse;
        timeline.clock = Some(Instant::now());
        let (lo, hi) = (timeline.start as f64, timeline.end as f64);
        let frame = timeline.frame;
        if !reverse && (frame >= hi || frame < lo) {
            self.seek_animation(lo);
        } else if reverse && (frame <= lo || frame > hi) {
            self.seek_animation(hi);
        }
    }

    fn set_track_take(&mut self, index: usize, take: usize) {
        if take >= self.doc.animations[index].takes.len() {
            return;
        }
        self.timeline.playing = false;
        self.timeline.clock = None;
        let (start, end) = self.doc.animations[index].takes[take].range();
        if index == self.timeline.selected {
            let frame = self.timeline.frame;
            if !(start..=end).contains(&frame) {
                self.timeline.frame = start;
            }
        }
        let frame = self
            .local_frame(index, self.timeline.frame)
            .clamp(start, end);
        self.request_pose(index, take, frame);
        self.sync_tracks();
    }

    fn select_track(&mut self, index: usize) {
        if index < self.timeline.tracks.len() && index != self.timeline.selected {
            self.timeline.playing = false;
            self.timeline.clock = None;
            self.timeline.selected = index;
            self.sync_tracks();
        }
    }

    /// Key times for a track's take, computed once on a worker thread.
    fn track_keys(&mut self, index: usize, take: usize) -> Option<Arc<KeySummary>> {
        let clip = &self.doc.animations[index];
        let key = (source_id(clip), take);
        match self.timeline.keys.get(&key) {
            Some(Keys::Ready(keys)) => return Some(keys.clone()),
            Some(_) => return None,
            None => {}
        }
        let (sender, receiver) = mpsc::channel();
        let source = clip.clone();
        let spawn = std::thread::Builder::new()
            .name("beaver-fbx-keys".into())
            .spawn(move || {
                let _ = sender.send(source.key_summary(take));
            });
        self.timeline.keys.insert(
            key,
            if spawn.is_ok() {
                Keys::Pending(receiver)
            } else {
                Keys::Failed
            },
        );
        None
    }

    fn poll_keys(&mut self) -> bool {
        let mut pending = false;
        for keys in self.timeline.keys.values_mut() {
            if let Keys::Pending(receiver) = keys {
                *keys = match receiver.try_recv() {
                    Ok(Ok(summary)) => Keys::Ready(Arc::new(summary)),
                    Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => Keys::Failed,
                    Err(mpsc::TryRecvError::Empty) => {
                        pending = true;
                        continue;
                    }
                };
            }
        }
        pending
    }

    /// Install a finished pose and start evaluating the next requested one.
    /// Returns false if playback stopped because of an error.
    fn poll_track(&mut self, index: usize) -> bool {
        let result = self.timeline.tracks[index]
            .job
            .as_ref()
            .map(|job| job.receiver.try_recv());
        match result {
            Some(Ok(result)) => {
                let track = &mut self.timeline.tracks[index];
                let job = track.job.take().unwrap();
                let same_source = self.doc.animations.get(index).is_some_and(|clip| {
                    Arc::ptr_eq(&clip.source, &job.clip.source) && clip.slots == job.clip.slots
                });
                // During playback show each completed pose. While paused,
                // superseded scrub requests should never flash an old frame.
                let desired = track.target == Some((job.take, job.frame));
                if desired {
                    track.target = None;
                }
                if same_source && (desired || self.timeline.playing) {
                    let result = result.and_then(|triangles| {
                        self.doc
                            .apply_fbx_pose(index, job.take, job.frame, triangles)
                    });
                    match result {
                        Ok(()) => {
                            self.reset_refinement();
                            self.dirty = true;
                            self.unsaved = true;
                            self.motion_reference = None;
                            self.shutter_geometry = None;
                        }
                        Err(error) => {
                            self.pause_animation();
                            self.status = error;
                            return false;
                        }
                    }
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.pause_animation();
                self.status = "The FBX animation worker stopped unexpectedly.".into();
                return false;
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }
        let track = &self.timeline.tracks[index];
        if track.job.is_none()
            && let Some((take, frame)) = track.target
        {
            let clip = self.doc.animations[index].clone();
            let (sender, receiver) = mpsc::channel();
            let source = clip.clone();
            let spawn = std::thread::Builder::new()
                .name("beaver-fbx-frame".into())
                .spawn(move || {
                    let _ = sender.send(source.evaluate(take, frame));
                });
            match spawn {
                Ok(_) => {
                    self.timeline.tracks[index].job = Some(FrameJob {
                        clip,
                        take,
                        frame,
                        receiver,
                    })
                }
                Err(error) => {
                    self.pause_animation();
                    self.status = error.to_string();
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn poll_timeline(&mut self, ctx: &egui::Context) {
        if self.doc.animations.is_empty() || self.import_in_progress() {
            self.pause_animation();
            return;
        }
        self.sync_tracks();
        if self.output_job.is_none() {
            self.timeline.rendering = None;
        } else {
            self.pause_animation();
            return;
        }
        if self.poll_keys() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if self.timeline.playing {
            let now = Instant::now();
            let timeline = &mut self.timeline;
            let dt = timeline
                .clock
                .replace(now)
                .map_or(0., |last| now.duration_since(last).as_secs_f64());
            let (lo, hi) = (timeline.start as f64, timeline.end as f64);
            let (frame, playing) = advance(
                timeline.frame,
                dt * timeline.fps * timeline.speed,
                lo,
                hi,
                timeline.repeat,
                &mut timeline.reverse,
            );
            timeline.playing = playing;
            if !playing {
                timeline.clock = None;
            }
            self.seek_animation(frame);
        }
        for index in 0..self.timeline.tracks.len() {
            if !self.poll_track(index) {
                return;
            }
        }
        if self.timeline.playing || self.timeline.tracks.iter().any(|t| t.job.is_some()) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.timeline.render_when_ready && !self.timeline_busy() {
            self.timeline.render_when_ready = false;
            self.begin_render(ctx);
        }
    }

    fn begin_animation_render(&mut self, ctx: &egui::Context) {
        let index = self.timeline.selected;
        let take = self.track_pose(index).0;
        let clip = &self.doc.animations[index];
        let (start, end) = clip.takes[take].range();
        if self.timeline.step == 0
            || self.timeline.end < self.timeline.start
            || (self.timeline.start as f64) < start
            || (self.timeline.end as f64) > end
        {
            self.status =
                "Choose an ascending frame range within the take and a positive step.".into();
            return;
        }
        if self.timeline.exr && self.kernel_for(render_controls::Target::Final) == "info" {
            self.status = "Info channel animation sequences use PNG output.".into();
            return;
        }
        let others = (0..self.timeline.tracks.len())
            .filter(|&i| i != index && self.track_follows_playhead(i))
            .map(|i| (i, self.track_pose(i).0))
            .collect();
        let Some(parent) = rfd::FileDialog::new()
            .set_title("Choose animation output folder")
            .pick_folder()
        else {
            return;
        };
        let directory = match tempfile::Builder::new()
            .prefix("Beaver3D-animation-")
            .tempdir_in(parent)
        {
            Ok(directory) => directory.keep(),
            Err(error) => {
                self.status = error.to_string();
                return;
            }
        };
        let sequence = render_job::Sequence {
            animation: index,
            take,
            others,
            start: self.timeline.start,
            end: self.timeline.end,
            step: self.timeline.step,
            exr: self.timeline.exr,
            directory: directory.clone(),
        };
        let samples = self
            .number("pathTraceSamples", 64.)
            .clamp(1., render_job::MAX_SAMPLES as f32) as u32;
        let request = self.trace_request(self.output_size(), samples, true);
        match render_job::RenderJob::start_sequence(request, ctx.clone(), sequence) {
            Ok(job) => {
                self.pause_animation();
                self.timeline.rendering =
                    Some((self.timeline.start, self.timeline.end, self.timeline.step));
                self.show_render = true;
                self.output_job = Some(job);
                self.output_image = None;
                self.output_alpha = None;
                self.output_linear = None;
                self.output_texture = None;
                self.status = format!("Animation output: {}", directory.display());
            }
            Err(error) => self.status = error,
        }
    }
}

impl fbx::animation::Take {
    fn range(&self) -> (f64, f64) {
        (self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wait(app: &mut BeaverApp) {
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        app.poll_timeline(&ctx);
        while app.timeline_busy() {
            assert!(Instant::now() < deadline, "frame evaluation timed out");
            app.poll_timeline(&ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn target(app: &mut BeaverApp, track: usize, pose: (usize, f64)) {
        app.sync_tracks();
        app.timeline.tracks[track].target = Some(pose);
    }
    /// Two appended copies of the animated fixture: two independent tracks.
    fn two_tracks() -> Document {
        let mut doc = fbx::tests::animated_document();
        doc.append_model(fbx::tests::animated_document()).unwrap();
        assert_eq!(doc.animations.len(), 2);
        doc
    }
    fn first_x(app: &BeaverApp, track: usize) -> f32 {
        let slots: Vec<_> = app.doc.animations[track]
            .slots
            .iter()
            .map(|(_, slot)| *slot)
            .collect();
        app.doc
            .triangles
            .iter()
            .find(|t| slots.contains(&t.material))
            .unwrap()
            .positions[0][0]
    }
    #[test]
    fn scrubs_coalesce_and_replaced_sources_cannot_install_stale_geometry() {
        let mut app = crate::model_editor::tests::app();
        app.doc = fbx::tests::animated_document();
        let original = app.doc.triangles[0].positions[0];
        let ctx = egui::Context::default();
        target(&mut app, 0, (0, 6.));
        app.poll_timeline(&ctx);
        app.timeline.tracks[0].target = Some((1, 24.));
        wait(&mut app);
        assert_eq!(app.doc.animations[0].take, 1);
        assert_eq!(app.doc.animations[0].frame, 24.);
        assert!((app.doc.triangles[0].positions[0][0] - original[0] + 4.).abs() < 1e-5);
        app.timeline.tracks[0].target = Some((0, 12.));
        app.poll_timeline(&ctx);
        app.doc = fbx::tests::animated_document();
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 0.);
        assert_eq!(app.doc.triangles[0].positions[0], original);
    }
    #[test]
    fn playback_advances_with_time_loops_and_stops_at_the_end() {
        let mut app = crate::model_editor::tests::app();
        app.doc = fbx::tests::animated_document();
        let ctx = egui::Context::default();
        app.timeline.playing = true;
        app.timeline.repeat = Repeat::Once;
        app.timeline.clock = Some(Instant::now() - Duration::from_secs(2));
        app.poll_timeline(&ctx);
        assert!(!app.timeline.playing);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 24.);
        app.timeline.playing = true;
        app.timeline.repeat = Repeat::Loop;
        app.timeline.clock = Some(Instant::now() - Duration::from_millis(500));
        app.poll_timeline(&ctx);
        assert!(app.timeline.playing);
        assert!((app.timeline.frame - 12.).abs() < 0.1);
        let pending = app.timeline.tracks[0].target.or(app.timeline.tracks[0]
            .job
            .as_ref()
            .map(|job| (job.take, job.frame)));
        assert!((pending.unwrap().1 - 12.).abs() < 0.1);
        app.pause_animation();
        assert!(!app.timeline_busy());
    }
    #[test]
    fn repeat_modes_wrap_bounce_and_stop() {
        let mut reverse = false;
        assert_eq!(
            advance(20., 8., 0., 24., Repeat::Loop, &mut reverse),
            (4., true)
        );
        assert_eq!(
            advance(20., 8., 0., 24., Repeat::Once, &mut reverse),
            (24., false)
        );
        assert_eq!(
            advance(20., 8., 0., 24., Repeat::PingPong, &mut reverse),
            (20., true)
        );
        assert!(reverse, "ping-pong turns around at the out point");
        assert_eq!(
            advance(20., 22., 0., 24., Repeat::PingPong, &mut reverse),
            (2., true)
        );
        assert!(!reverse, "and again at the in point");
        reverse = true;
        assert_eq!(
            advance(4., 8., 0., 24., Repeat::Loop, &mut reverse),
            (20., true)
        );
        assert_eq!(
            advance(4., 8., 0., 24., Repeat::Once, &mut reverse),
            (0., false)
        );
        assert_eq!(
            advance(4., 8., 0., 0., Repeat::Loop, &mut reverse),
            (0., false)
        );
    }
    #[test]
    fn one_playhead_drives_every_unmuted_track() {
        let mut app = crate::model_editor::tests::app();
        app.doc = two_tracks();
        let start = [first_x(&app, 0), first_x(&app, 1)];
        app.sync_tracks();
        assert_eq!(app.timeline.tracks.len(), 2);
        app.scrub_animation(12.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 12.);
        assert_eq!(app.doc.animations[1].frame, 12.);
        assert!((first_x(&app, 0) - start[0] - 1.).abs() < 1e-5);
        assert!((first_x(&app, 1) - start[1] - 1.).abs() < 1e-5);
        // A muted track holds its pose; solo silences the others.
        app.timeline.tracks[1].muted = true;
        app.scrub_animation(24.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 24.);
        assert_eq!(app.doc.animations[1].frame, 12.);
        app.timeline.tracks[1].muted = false;
        app.timeline.tracks[1].solo = true;
        app.scrub_animation(0.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 24.);
        assert_eq!(app.doc.animations[1].frame, 0.);
        // Each track keeps its own take; the playhead clamps into it.
        app.timeline.tracks[1].solo = false;
        app.set_track_take(1, 1);
        wait(&mut app);
        assert_eq!(app.doc.animations[1].take, 1);
        assert_eq!(app.doc.animations[0].take, 0);
        app.scrub_animation(6.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 6.);
        assert_eq!(
            (app.doc.animations[1].take, app.doc.animations[1].frame),
            (1, 6.)
        );
    }
    #[test]
    fn stepping_and_reverse_playback_stay_on_whole_frames() {
        let mut app = crate::model_editor::tests::app();
        app.doc = fbx::tests::animated_document();
        app.sync_tracks();
        app.scrub_animation(10.4);
        app.step_animation(1);
        assert_eq!(app.timeline.frame, 11.);
        app.step_animation(-1);
        assert_eq!(app.timeline.frame, 10.);
        app.scrub_animation(500.);
        assert_eq!(app.timeline.frame, 24., "scrubs clamp to the tracks");
        // Reverse playback from the in point restarts at the out point.
        app.scrub_animation(0.);
        app.toggle_playback(true);
        assert!(app.timeline.playing && app.timeline.reverse);
        assert_eq!(app.timeline.frame, 24.);
        app.toggle_playback(true);
        assert!(!app.timeline.playing);
    }
    #[test]
    fn key_summaries_report_curve_keys_per_channel() {
        let doc = fbx::tests::animated_document();
        let keys = doc.animations[0].key_summary(0).unwrap();
        assert_eq!(keys.keys, vec![0., 1.]);
        assert_eq!(keys.channels.len(), 1);
        assert_eq!(keys.channels[0].keys, vec![0., 1.]);
        assert!(doc.animations[0].key_summary(9).is_err());
    }
    #[test]
    fn still_render_waits_for_the_latest_requested_frame() {
        let mut app = crate::model_editor::tests::app();
        app.doc = fbx::tests::animated_document();
        app.assets = SceneAssets::new(&app.doc);
        app.settings["resolution"] = json!(256);
        app.settings["pathTraceSamples"] = json!(1);
        target(&mut app, 0, (0, 24.));
        app.begin_render(&egui::Context::default());
        assert!(app.output_job.is_none());
        assert!(app.timeline.render_when_ready);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 24.);
        assert!(app.output_job.is_some() || app.output_image.is_some());
        app.output_job = None;
    }
}
