//! A deterministic procedural track shared by scrubbing and sequence rendering.
use crate::{BeaverApp, document::*, models, viewport::Camera};
#[cfg(test)]
use eframe::egui;

mod ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Model,
    Camera,
}

#[derive(Clone)]
pub(super) struct Controls {
    mode: Mode,
    model: u64,
    axis: usize,
    degrees: f64,
    start: i64,
    end: i64,
    fps: f64,
    error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Turntable {
    pub mode: Mode,
    pub model: u64,
    pub axis: usize,
    pub degrees: f64,
    pub start: i64,
    pub end: i64,
    pub fps: f64,
    pub frame: f64,
    rotation: V3,
    camera: Camera,
    restore_camera: Camera,
}

impl Turntable {
    pub fn validate(&self, doc: &Document) -> Result<(), String> {
        if self.axis > 2
            || self.start.abs_diff(0) > 1_000_000_000
            || self.end.abs_diff(0) > 1_000_000_000
            || self.start.abs_diff(self.end) >= 1_000_000
            || self.end < self.start
            || !self.frame.is_finite()
            || !self.degrees.is_finite()
            || self.degrees.abs() > 36000.
            || !self.fps.is_finite()
            || !(0.1..=240.).contains(&self.fps)
            || !self.rotation.iter().all(|v| v.is_finite())
            || [&self.camera, &self.restore_camera].iter().any(|c| {
                ![c.yaw, c.pitch, c.roll, c.distance]
                    .iter()
                    .chain(c.pan.iter())
                    .chain(c.target.iter())
                    .all(|v| v.is_finite())
                    || c.distance <= 0.
            })
            || !models::all(doc).iter().any(|m| m.id == self.model)
        {
            return Err("Invalid turntable track or missing target model.".into());
        }
        Ok(())
    }

    /// Half-open angular cycle: 120 frames sample 0..357 degrees, so looping
    /// never repeats the first view at the end. Negative sweeps reverse it.
    pub fn angle(&self, frame: f64) -> f32 {
        (self.degrees * (frame - self.start as f64) / (self.end as f64 - self.start as f64 + 1.))
            as f32
    }

    pub fn apply(
        &self,
        doc: &mut Document,
        camera: &mut Camera,
        frame: f64,
    ) -> Result<bool, String> {
        match self.mode {
            Mode::Model => {
                let model = models::all(doc)
                    .into_iter()
                    .find(|m| m.id == self.model)
                    .ok_or("Turntable target model no longer exists.")?;
                let rotation = world_rotation(self.rotation, self.axis, self.angle(frame));
                models::set_transform(doc, model.id, model.position(), rotation, model.scale)
            }
            Mode::Camera => {
                let next = self.camera.yaw + self.angle(frame).to_radians();
                let changed = camera.yaw != next
                    || camera.target != self.camera.target
                    || camera.pitch != self.camera.pitch
                    || camera.roll != self.camera.roll
                    || camera.distance != self.camera.distance
                    || camera.pan != self.camera.pan;
                *camera = self.camera.clone();
                camera.yaw = next;
                Ok(changed)
            }
        }
    }

    fn restore(&self, doc: &mut Document, camera: &mut Camera) -> Result<(), String> {
        match self.mode {
            Mode::Model => {
                if let Some(model) = models::all(doc).into_iter().find(|m| m.id == self.model) {
                    models::set_transform(
                        doc,
                        model.id,
                        model.position(),
                        self.rotation,
                        model.scale,
                    )?;
                }
            }
            Mode::Camera => *camera = self.restore_camera.clone(),
        }
        Ok(())
    }
}

/// Compose a world-axis rotation with the existing Euler XYZ orientation.
fn world_rotation(base: V3, axis: usize, angle: f32) -> V3 {
    if angle == 0. {
        return base;
    }
    let mut delta = [0.; 3];
    delta[axis] = angle;
    let columns: [V3; 3] = std::array::from_fn(|i| {
        let mut basis = [0.; 3];
        basis[i] = 1.;
        models::rotate_vector(models::rotate_vector(basis, base), delta)
    });
    let y = (-columns[0][2]).clamp(-1., 1.).asin();
    let (x, z) = if y.cos().abs() > 1e-5 {
        (
            columns[1][2].atan2(columns[2][2]),
            columns[0][1].atan2(columns[0][0]),
        )
    } else {
        (0., (-columns[1][0]).atan2(columns[1][1]))
    };
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

impl BeaverApp {
    pub(crate) fn configure_turntable(&mut self, values: &Value) -> Result<Value, String> {
        use crate::plugins::mcp::application::{boolean, fields, number};
        fields(
            values,
            &[
                "enabled", "mode", "model", "axis", "degrees", "start", "end", "fps",
            ],
        )?;
        let enabled = boolean(values, "enabled", true)?;
        let old = self.doc.turntable.clone();
        let mode = match values["mode"].as_str() {
            Some("model") => Mode::Model,
            Some("camera") => Mode::Camera,
            None if values.get("mode").is_none() => old.as_ref().map_or(Mode::Model, |t| t.mode),
            _ => return Err("mode must be model or camera.".into()),
        };
        let model = match values.get("model") {
            Some(value) => value
                .as_u64()
                .ok_or("model must be an unsigned model id.")?,
            None => old
                .as_ref()
                .map(|t| t.model)
                .or(self.selected_model)
                .or_else(|| models::all(&self.doc).first().map(|m| m.id))
                .unwrap_or(0),
        };
        let axis = match values["axis"].as_str() {
            Some("x") => 0,
            Some("y") => 1,
            Some("z") => 2,
            None if values.get("axis").is_none() => old.as_ref().map_or(1, |t| t.axis),
            _ => return Err("axis must be x, y or z.".into()),
        };
        let degrees = number(
            values,
            "degrees",
            old.as_ref().map_or(360., |t| t.degrees),
            -36000.,
            36000.,
        )?;
        let fps = number(
            values,
            "fps",
            old.as_ref().map_or(
                if self.timeline.fps > 0. {
                    self.timeline.fps
                } else {
                    24.
                },
                |t| t.fps,
            ),
            0.1,
            240.,
        )?;
        let integer = |key: &str, default: i64| -> Result<i64, String> {
            match values.get(key) {
                None => Ok(default),
                Some(v) => v
                    .as_i64()
                    .filter(|v| v.abs_diff(0) <= 1_000_000_000)
                    .ok_or_else(|| format!("{key} must be an integer within ±1,000,000,000.")),
            }
        };
        let has_animation = !self.doc.animations.is_empty();
        let start = integer(
            "start",
            old.as_ref().map_or(
                if has_animation {
                    self.timeline.start
                } else {
                    0
                },
                |t| t.start,
            ),
        )?;
        let end = integer(
            "end",
            old.as_ref().map_or(
                if has_animation {
                    self.timeline.end
                } else {
                    119
                },
                |t| t.end,
            ),
        )?;
        if end < start || start.abs_diff(end) >= 1_000_000 {
            return Err("Choose an ascending turntable range of at most 1,000,000 frames.".into());
        }
        // Validate before restoring or changing anything, including memberships.
        if enabled && !models::all(&self.doc).iter().any(|m| m.id == model) {
            return Err("Choose a model from get_application_state models.".into());
        }
        self.pause_animation();
        if let Some(old) = &old {
            old.restore(&mut self.doc, &mut self.camera)?;
        }
        self.doc.turntable = None;
        if enabled {
            let model_state = models::all(&self.doc)
                .into_iter()
                .find(|m| m.id == model)
                .unwrap();
            let mut camera = self.camera.clone();
            let bounds = self.doc.bounds();
            camera.target = mul(
                sub(model_state.position(), bounds.0),
                2. / bounds.1.max(1e-6),
            );
            let track = Turntable {
                mode,
                model,
                axis,
                degrees,
                start,
                end,
                fps,
                frame: start as f64,
                rotation: model_state.rotation,
                camera,
                restore_camera: self.camera.clone(),
            };
            track.apply(&mut self.doc, &mut self.camera, start as f64)?;
            self.doc.turntable = Some(track);
            self.timeline.start = start;
            self.timeline.end = end;
            self.timeline.fps = fps;
            self.timeline.frame = start as f64;
            self.sync_tracks();
            self.seek_animation(start as f64);
        } else {
            self.timeline.range_for = None;
            self.timeline.fps = 0.;
        }
        self.timeline.view.fit = true;
        self.motion_reference = None;
        self.shutter_geometry = None;
        self.reset_refinement();
        self.dirty = true;
        self.unsaved = true;
        Ok(json!({"turntable":self.doc.turntable}))
    }

    pub(crate) fn apply_turntable_frame(&mut self, frame: f64) {
        if let Some(track) = self.doc.turntable.clone() {
            match track.apply(&mut self.doc, &mut self.camera, frame) {
                Ok(changed) => {
                    self.doc.turntable.as_mut().unwrap().frame = frame;
                    if changed {
                        self.reset_refinement();
                        self.dirty = true;
                        self.unsaved = true;
                        self.motion_reference = None;
                        self.shutter_geometry = None;
                    }
                }
                Err(error) => {
                    self.pause_animation();
                    self.status = error;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn app() -> BeaverApp {
        let mut app = crate::model_editor::tests::app();
        app.doc = Document::obj(
            "v -1 0 0\nv 1 0 0\nv 0 2 0\nv 0 0 0.5\nf 1 2 3\nf 1 4 2\nf 2 4 3\nf 3 4 1",
            "Wedge".into(),
        )
        .unwrap();
        models::ensure(&mut app.doc);
        app.assets = crate::assets::SceneAssets::new(&app.doc);
        app.settings["resolution"] = json!(64);
        app.settings["pathTraceSamples"] = json!(1);
        app.settings["rustFinalBackend"] = json!("cpu");
        app.settings["rustExportPathTracing"] = json!(true);
        app
    }

    fn call(app: &mut BeaverApp, action: &str, values: Value) -> Value {
        app.mcp_application_call(
            "animation",
            &json!({"action":action,"values":values}),
            &egui::Context::default(),
        )
        .unwrap()
    }

    fn wait(app: &mut BeaverApp) {
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            app.poll_timeline(&ctx);
            app.poll_render(&ctx);
            app.poll_sequence_export(&ctx);
            if !app.timeline_busy() && app.output_job.is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "Timed out: {}", app.status);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn close(a: V3, b: V3) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 2e-5, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn turntable_scrubbing_is_absolute_preserves_other_models_and_restores_pose() {
        let mut app = app();
        app.doc.append_model(Document::sphere()).unwrap();
        models::set_transform(
            &mut app.doc,
            0,
            [0., 1., 0.],
            [24., 35., -18.],
            [1., 2., 0.5],
        )
        .unwrap();
        let original = app.doc.clone();
        let initial = models::all(&app.doc)[0].clone();
        call(
            &mut app,
            "turntable",
            json!({"model":0,"start":0,"end":119,"axis":"y"}),
        );
        app.seek_animation(30.);
        let first = app.doc.triangles.clone();
        app.seek_animation(90.);
        app.seek_animation(30.);
        for (a, b) in first.iter().zip(&app.doc.triangles) {
            for (a, b) in a.positions.iter().zip(b.positions) {
                close(*a, b);
            }
        }
        let target = &models::all(&app.doc)[0];
        for basis in [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]] {
            close(
                models::rotate_vector(basis, target.rotation),
                models::rotate_vector(
                    models::rotate_vector(basis, initial.rotation),
                    [0., 90., 0.],
                ),
            );
        }
        for (a, b) in original.triangles.iter().zip(&app.doc.triangles) {
            if models::read(&app.doc.materials[a.material]).unwrap().id != 0 {
                assert_eq!(a.positions, b.positions);
            }
        }
        call(&mut app, "turntable", json!({"enabled":false}));
        for (a, b) in original.triangles.iter().zip(&app.doc.triangles) {
            for (a, b) in a.positions.iter().zip(b.positions) {
                close(*a, b);
            }
        }
        assert_eq!(models::all(&app.doc)[0].rotation, initial.rotation);
    }

    #[test]
    fn turntable_camera_orbits_selected_pivot_and_mode_switch_restores_the_view() {
        let mut app = app();
        models::set_transform(&mut app.doc, 0, [2., 3., -1.], [10., 20., 30.], [1.; 3]).unwrap();
        let camera = app.camera.clone();
        let points = app.doc.triangles[0].positions;
        call(
            &mut app,
            "turntable",
            json!({"mode":"camera","degrees":-360,"start":0,"end":3}),
        );
        let track = app.doc.turntable.clone().unwrap();
        assert_eq!(track.angle(0.), 0.);
        assert_eq!(track.angle(3.), -270.);
        app.seek_animation(1.);
        assert!((app.camera.yaw - camera.yaw + std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(app.camera.distance, camera.distance);
        assert_eq!(app.camera.pitch, camera.pitch);
        assert_eq!(app.doc.triangles[0].positions, points);
        close(
            app.camera.target,
            mul(
                sub([2., 3., -1.], app.doc.bounds().0),
                2. / app.doc.bounds().1,
            ),
        );
        call(&mut app, "turntable", json!({"mode":"model"}));
        assert_eq!(json!(app.camera), json!(camera));
        call(&mut app, "turntable", json!({"enabled":false}));
        assert_eq!(json!(app.camera), json!(camera));
    }

    #[test]
    fn turntable_validation_rejects_bad_requests_without_partial_changes() {
        let mut app = app();
        call(&mut app, "turntable", json!({}));
        app.seek_animation(30.);
        let before = json!(app.doc);
        for values in [
            json!({"model":99}),
            json!({"mode":"bad"}),
            json!({"axis":"w"}),
            json!({"start":5,"end":4}),
            json!({"end":1000000}),
            json!({"fps":0}),
            json!({"degrees":"360"}),
            json!({"enabled":"no"}),
            json!({"surprise":true}),
        ] {
            assert!(
                app.mcp_application_call(
                    "animation",
                    &json!({"action":"turntable","values":values}),
                    &egui::Context::default()
                )
                .is_err()
            );
            assert_eq!(json!(app.doc), before);
        }
        for args in [
            json!({"action":"seek","take":0}),
            json!({"action":"configure","track":0}),
        ] {
            assert!(
                app.mcp_application_call("animation", &args, &egui::Context::default())
                    .is_err()
            );
        }
    }

    #[test]
    fn turntable_project_round_trip_keeps_playhead_and_does_not_double_rotation() {
        for mode in ["model", "camera"] {
            let mut app = app();
            call(
                &mut app,
                "turntable",
                json!({"mode":mode,"fps":30,"start":10,"end":129}),
            );
            app.seek_animation(40.);
            let expected = app.doc.triangles[0].positions;
            let camera = json!(app.camera);
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("Turntable.beaver");
            app.doc
                .save(&path, &json!({"rustCamera":app.camera}))
                .unwrap();
            let (doc, settings) = Document::load(&path).unwrap();
            app.doc = doc;
            app.settings = settings;
            app.timeline = Default::default();
            app.restore_saved_camera();
            let state = app.mcp_animation_state();
            assert_eq!(state["frame"], 40.);
            assert_eq!(state["fps"], 30.);
            app.seek_animation(40.);
            assert_eq!(json!(app.camera), camera);
            for (a, b) in app.doc.triangles[0].positions.iter().zip(expected) {
                close(*a, b);
            }
            let mut corrupt = json!(app.doc);
            corrupt["turntable"]["axis"] = json!(7);
            assert!(
                serde_json::from_value::<Document>(corrupt)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }

    #[test]
    fn turntable_drives_static_playback_and_renders_both_modes_as_png_and_exr() {
        for mode in ["model", "camera"] {
            for exr in [false, true] {
                let mut app = app();
                call(
                    &mut app,
                    "turntable",
                    json!({"mode":mode,"start":0,"end":3,"fps":12}),
                );
                call(&mut app, "play", json!({}));
                app.timeline.clock = Some(Instant::now() - Duration::from_millis(125));
                app.poll_timeline(&egui::Context::default());
                assert!((app.timeline.frame - 1.5).abs() < 0.1);
                call(&mut app, "pause", json!({}));
                let points = app.doc.triangles[0].positions;
                let camera = json!(app.camera);
                call(&mut app, "configure", json!({"step":2,"exr":exr}));
                let temp = tempfile::tempdir().unwrap();
                let output = temp.path().join("frames");
                app.mcp_application_call(
                    "animation",
                    &json!({"action":"render_sequence","path":output}),
                    &egui::Context::default(),
                )
                .unwrap();
                wait(&mut app);
                let manifest: Value =
                    serde_json::from_slice(&std::fs::read(output.join("sequence.json")).unwrap())
                        .unwrap();
                assert_eq!(manifest["plannedFrames"], 2);
                assert_eq!(manifest["outputFramesPerSecond"], 6.);
                assert_eq!(manifest["lastFrame"], 2);
                assert_eq!(manifest["turntable"]["mode"], mode);
                let extension = if exr { "exr" } else { "png" };
                let a = image::open(output.join(format!("frame_000000.{extension}"))).unwrap();
                let b = image::open(output.join(format!("frame_000002.{extension}"))).unwrap();
                assert_ne!(a.to_rgba32f(), b.to_rgba32f(), "{mode}, exr={exr}");
                assert_eq!(
                    app.doc.triangles[0].positions, points,
                    "render mutates only its snapshot"
                );
                assert_eq!(json!(app.camera), camera);
                assert!(
                    app.mcp_application_call(
                        "animation",
                        &json!({"action":"render_sequence","path":output}),
                        &egui::Context::default()
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn turntable_and_fbx_tracks_share_time_and_muted_tracks_hold_their_pose() {
        let mut app = app();
        app.doc = crate::fbx::tests::animated_document();
        models::ensure(&mut app.doc);
        app.assets = crate::assets::SceneAssets::new(&app.doc);
        call(&mut app, "turntable", json!({"fps":48,"start":0,"end":95}));
        app.seek_animation(24.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 12.);
        let shown = app.doc.triangles.clone();
        call(&mut app, "configure", json!({"muted":true}));
        app.seek_animation(48.);
        wait(&mut app);
        assert_eq!(app.doc.animations[0].frame, 12.);
        assert_ne!(app.doc.triangles[0].positions, shown[0].positions);
        let ctx = egui::Context::default();
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("frames");
        call(
            &mut app,
            "configure",
            json!({"start":24,"end":48,"step":24}),
        );
        app.mcp_application_call(
            "animation",
            &json!({"action":"render_sequence","path":output}),
            &ctx,
        )
        .unwrap();
        wait(&mut app);
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(output.join("sequence.json")).unwrap()).unwrap();
        assert!(manifest["tracks"].as_array().unwrap().is_empty());
    }

    #[test]
    fn turntable_console_draws_for_static_models_and_setup_retains_choices() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.timeline.turntable_open = true;
        crate::panel_icons::install(&ctx);
        let draw = |app: &mut BeaverApp| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1440., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| app.timeline_bar(ctx),
            )
        };
        draw(&mut app);
        app.timeline.turntable_draft.as_mut().unwrap().mode = Mode::Camera;
        draw(&mut app);
        assert!(app.timeline.turntable_draft.as_ref().unwrap().mode == Mode::Camera);
        call(&mut app, "turntable", json!({}));
        let output = draw(&mut app);
        assert!(output.shapes.iter().any(
            |s| matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text()=="Turntable")
        ));
    }
}
