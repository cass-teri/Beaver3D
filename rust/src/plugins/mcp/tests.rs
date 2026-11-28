//! End-to-end checks: tool calls travel over the local socket to a test app
//! whose frames are pumped here, as the UI thread would.

use super::server::{
    self,
    tests::{DISCOVERY_LOCK, isolated_discovery},
};
use crate::{BeaverApp, model_editor::tests::app, plugins::PluginId};
use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

struct Session {
    app: BeaverApp,
    ctx: egui::Context,
    _discovery: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Session {
    fn new() -> Self {
        Self::with_plugins(None)
    }

    fn with_plugins(stored: Option<Value>) -> Self {
        let lock = DISCOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let discovery = isolated_discovery();
        let mut app = app();
        let ctx = egui::Context::default();
        match stored {
            Some(stored) => app.plugins = crate::plugins::Plugins::load(Some(&stored)),
            None => {
                let id = PluginId::parse(super::MANIFEST.id).unwrap();
                app.set_plugin_enabled(&ctx, id, true);
            }
        }
        app.unsaved = false;
        let mut session = Self {
            app,
            ctx,
            _discovery: discovery,
            _lock: lock,
        };
        session.frame();
        session
    }

    fn frame(&mut self) {
        self.app.poll_render(&self.ctx);
        self.app.update_plugins(&self.ctx);
    }

    /// Call a tool through the socket while pumping frames.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let tool = tool.to_owned();
        let worker = std::thread::spawn(move || server::call(&tool, &arguments));
        let started = Instant::now();
        while !worker.is_finished() {
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "tool call timed out"
            );
            self.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.join().unwrap().unwrap()
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], false, "{tool}: {result}");
        result
    }

    fn refused(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], true, "{tool} should fail: {result}");
        text(&result)
    }
}

fn text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn decoded(block: &Value) -> image::DynamicImage {
    let bytes = STANDARD.decode(block["data"].as_str().unwrap()).unwrap();
    image::load_from_memory(&bytes).unwrap()
}

#[test]
fn scene_and_settings_can_be_read() {
    let mut session = Session::new();
    let scene: Value = serde_json::from_str(&text(&session.ok("get_scene", json!({})))).unwrap();
    assert_eq!(scene["camera"]["yaw"], 0.55, "numbers are tidied");
    assert_eq!(scene["name"], session.app.doc.name);
    assert_eq!(scene["triangles"], session.app.doc.triangles.len());
    assert!(!scene["materials"].as_array().unwrap().is_empty());
    assert_eq!(scene["allowChanges"], true);

    let display = text(&session.ok("get_settings", json!({"group": "display"})));
    assert!(display.contains("\n# display\n"), "{display}");
    assert!(
        display.contains("\nexposure = 0 — number -16 to 16; default 0."),
        "{display}"
    );
    assert!(!display.contains("# sampling"));
    let samples = text(&session.ok(
        "get_settings",
        json!({"keys": ["pathTraceSamples", "pathTraceBounces"]}),
    ));
    assert!(
        samples.contains("\npathTraceSamples = 64 — integer"),
        "{samples}"
    );
    // Stored values win over catalogue defaults (the test scene stores 4).
    assert!(samples.contains("\npathTraceBounces = 4 —"), "{samples}");
    session.app.settings["rustOcioDisplay"] =
        json!({"display": "sRGB", "view": "ACES 1.0", "data": "A".repeat(5000)});
    let other = text(&session.ok(
        "get_settings",
        json!({"group": "post", "include_other": true}),
    ));
    assert!(other.contains("# other"), "{other}");
    let ocio = other
        .lines()
        .find(|line| line.starts_with("rustOcioDisplay = "))
        .unwrap();
    assert!(ocio.contains("ACES 1.0") && ocio.contains("KB") && ocio.contains("read-only"));
    assert!(!ocio.contains("AAAA"), "{ocio}");
    assert!(
        session
            .refused("get_settings", json!({"group": "nonsense"}))
            .contains("no settings group")
    );
}

#[test]
fn settings_change_are_checked_logged_and_undone() {
    let mut session = Session::new();
    session.app.settings["lighting"] = json!({"key": {"intensity": 1300.}});
    let reply = session.ok(
        "set_settings",
        json!({"values": {"exposure": 1.5, "keyIntensity": 900, "rustLightAngle": -1.0}, "reason": "brighter"}),
    );
    assert!(text(&reply).contains("exposure 0 → 1.5"), "{reply}");
    assert_eq!(session.app.settings["exposure"], 1.5);
    assert_eq!(session.app.settings["lighting"]["key"]["intensity"], 900.);
    assert!((session.app.light_angle + 1.).abs() < 1e-6);
    assert!(session.app.unsaved && session.app.dirty);

    for (values, expected) in [
        (json!({"exposure": 99}), "between"),
        (json!({"exposure": 0, "viewTransform": "agx"}), "one of"),
        (json!({"exposur": 1}), "Unknown setting"),
        (json!({"Exposure": 1}), "Did you mean exposure"),
        (json!({"rustOcioDisplay": {}}), "manages"),
        (json!({"viewTransform": "ocio"}), "display table"),
    ] {
        assert!(
            session
                .refused("set_settings", json!({"values": values}))
                .contains(expected),
            "{values} → {expected}"
        );
    }
    // A refused batch changes nothing.
    assert_eq!(session.app.settings["exposure"], 1.5);

    session.ok("undo", json!({}));
    assert!(session.app.settings["exposure"].is_null());
    assert_eq!(session.app.settings["lighting"]["key"]["intensity"], 1300.);
    assert!((session.app.light_angle - 0.8).abs() < 1e-6);
    assert!(
        session
            .refused("undo", json!({}))
            .contains("nothing to undo")
    );
}

#[test]
fn camera_and_materials_change_and_undo() {
    let mut session = Session::new();
    let yaw = session.app.camera.yaw;
    let distance = session.app.camera.distance;
    session.ok(
        "set_camera",
        json!({"yaw": 0.25, "distance": -1.0, "relative": true}),
    );
    assert!((session.app.camera.yaw - (yaw + 0.25)).abs() < 1e-6);
    assert!((session.app.camera.distance - (distance - 1.)).abs() < 1e-6);
    session.ok("set_camera", json!({"pitch": 9.0, "distance": 3.0}));
    assert_eq!(session.app.camera.pitch, 1.56);
    assert_eq!(session.app.camera.distance, 3.0);
    assert!(
        session
            .refused("set_camera", json!({}))
            .contains("at least one")
    );

    let name = session.app.doc.materials[0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = session.app.doc.materials[0]["inputs"].clone();
    let reply = session.ok(
        "set_material",
        json!({"material": name, "inputs": {"base_color": [0.9, 0.1, 0.1], "specular_roughness": 0.2}}),
    );
    assert!(text(&reply).contains("Roughness"), "{reply}");
    let inputs = &session.app.doc.materials[0]["inputs"];
    assert_eq!(inputs["base_color"]["value"], json!([0.9, 0.1, 0.1]));
    assert_eq!(
        inputs["specular_roughness"]["value"],
        json!([0.2, 0.2, 0.2])
    );
    let material: Value =
        serde_json::from_str(&text(&session.ok("get_material", json!({"material": 0})))).unwrap();
    assert_eq!(
        material["inputs"]["specular_roughness"]["value"],
        json!([0.2, 0.2, 0.2])
    );
    assert!(
        session
            .refused(
                "set_material",
                json!({"material": 0, "inputs": {"base_colour": 1}})
            )
            .contains("not an OpenPBR input")
    );
    assert!(
        session
            .refused(
                "set_material",
                json!({"material": 999, "inputs": {"base_color": 1}})
            )
            .contains("no material")
    );

    session.ok("undo", json!({"steps": 3}));
    assert_eq!(session.app.doc.materials[0]["inputs"], before);
    assert!((session.app.camera.yaw - yaw).abs() < 1e-6);
}

#[test]
fn renders_return_images_and_compare_with_a_reference() {
    let mut session = Session::new();
    let reply = session.ok(
        "render",
        json!({"width": 96, "samples": 2, "wait_seconds": 60, "format": "png"}),
    );
    let content = reply["content"].as_array().unwrap();
    assert!(text(&reply).contains("96×96"), "{reply}");
    assert!(text(&reply).contains("clipped"), "{reply}");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert_eq!(decoded(&content[1]).width(), 96);
    // The Output settings were not changed by the override.
    assert!(session.app.settings["resolution"] != 96);
    assert_eq!(session.app.output_image.as_ref().unwrap().size, [96, 96]);

    let again = session.ok("get_render", json!({"max_edge": 128}));
    assert_eq!(again["content"][1]["mimeType"], "image/jpeg");

    let folder = tempfile::tempdir().unwrap();
    let reference = folder.path().join("reference.png");
    image::RgbaImage::from_pixel(192, 96, image::Rgba([90, 90, 90, 255]))
        .save(&reference)
        .unwrap();
    let comparison = session.ok(
        "compare_to_reference",
        json!({"path": reference.to_str().unwrap(), "max_edge": 128}),
    );
    assert!(text(&comparison).contains("Mean absolute error"));
    assert_eq!(comparison["content"].as_array().unwrap().len(), 3);
    // Later renders report their error against the remembered reference.
    let next = session.ok("render", json!({"width": 64, "samples": 1}));
    assert!(
        text(&next).contains("Mean absolute error against"),
        "{next}"
    );

    let saved = folder.path().join("render.png");
    session.ok("save_render", json!({"path": saved.to_str().unwrap()}));
    assert_eq!(image::open(&saved).unwrap().width(), 64);
    assert!(
        session
            .refused("save_render", json!({"path": saved.to_str().unwrap()}))
            .contains("already exists")
    );
    assert!(
        session
            .refused("save_render", json!({"path": "relative.png"}))
            .contains("absolute")
    );
}

#[test]
fn presets_merge_and_changes_can_be_switched_off() {
    let mut session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    let preset = folder.path().join("preset.json");
    std::fs::write(
        &preset,
        json!({"beaverPreset": {"version": 1, "scope": "render-settings", "name": "Test"},
               "exposure": 2, "pathTraceSamples": 8})
        .to_string(),
    )
    .unwrap();
    let full = folder.path().join("studio.json");
    std::fs::write(&full, json!({"exposure": 3}).to_string()).unwrap();
    session.ok("load_preset", json!({"path": preset.to_str().unwrap()}));
    assert_eq!(session.app.settings["exposure"], 2);
    assert_eq!(session.app.settings["pathTraceSamples"], 8);
    assert!(
        session
            .refused("load_preset", json!({"path": full.to_str().unwrap()}))
            .contains("render-settings")
    );
    session.ok("undo", json!({}));
    assert!(session.app.settings["exposure"].is_null());
    assert_eq!(session.app.settings["pathTraceSamples"], 64);
    drop(session);

    let mut locked = Session::with_plugins(Some(json!({
        "enabled": [super::MANIFEST.id],
        "settings": {(super::MANIFEST.id): {"allowChanges": false}},
    })));
    assert!(
        locked
            .refused("set_settings", json!({"values": {"exposure": 1}}))
            .contains("Allow changes")
    );
    assert!(locked.app.settings["exposure"].is_null());
    locked.ok("get_scene", json!({}));
}

#[test]
fn turning_the_plugin_off_stops_the_server() {
    let mut session = Session::new();
    session.ok("get_scene", json!({}));
    let id = PluginId::parse(super::MANIFEST.id).unwrap();
    session
        .app
        .set_plugin_enabled(&session.ctx.clone(), id, false);
    let error = server::call("get_scene", &json!({})).unwrap_err();
    assert!(error.contains("not running"), "{error}");
}
