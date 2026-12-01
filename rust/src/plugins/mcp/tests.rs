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
        self.app.poll_local_import(&self.ctx);
        self.app.poll_render(&self.ctx);
        self.app.poll_sequence_export(&self.ctx);
        self.app.poll_timeline(&self.ctx);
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

#[test]
fn idle_refinement_is_read_only_to_mcp_and_ignored_by_presets_and_undo() {
    let mut session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("preset.json");
    for enabled in [false, true] {
        session.app.set_idle_refinement(enabled);
        let exposure = session.app.settings["exposure"].clone();
        assert!(
            session
                .refused(
                    "set_settings",
                    json!({"values": {
                        "rustPathTracing": !enabled, "exposure": 2
                    }})
                )
                .contains("user-only")
        );
        assert_eq!(session.app.settings["exposure"], exposure);
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "beaverPreset":{"version":1,"scope":"render-settings"},
                "rustPathTracing": !enabled, "exposure": 1
            }))
            .unwrap(),
        )
        .unwrap();
        session.ok("load_preset", json!({"path":path}));
        assert_eq!(session.app.path_preview_enabled(), enabled);
        session.ok("undo", json!({}));
        assert_eq!(session.app.path_preview_enabled(), enabled);
        let settings = text(&session.ok("get_settings", json!({"keys":["rustPathTracing"]})));
        assert!(
            settings.contains(&format!("rustPathTracing = {enabled}")),
            "{settings}"
        );
        assert!(settings.contains("User-only"));
        for preset in [
            json!({"rustPathTracing":!enabled}),
            json!({
                "beaverPreset":{"version":1,"scope":"render-settings"},
                "rustPathTracing":!enabled
            }),
        ] {
            std::fs::write(&path, serde_json::to_vec(&preset).unwrap()).unwrap();
            session.ok("studio_preset", json!({"action":"load","path":path}));
            assert_eq!(session.app.path_preview_enabled(), enabled);
            assert_eq!(session.app.settings["rustPathTracing"], enabled);
        }
    }
}

#[test]
fn application_camera_light_and_model_controls_round_trip() {
    let mut session = Session::new();
    session.app.doc.usd = Some(
        json!({"metersPerUnit":0.01,"upAxis":"Y","cameras":[{"path":"/Hidden/renderCam_main","name":"renderCam_main","visible":false,"projection":"perspective","focalLength":40,"verticalAperture":24,"focusDistance":169,"fStop":8,"worldTransform":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,300,1]}]}),
    );
    let state: Value = serde_json::from_str(&text(
        &session.ok("get_application_state", json!({"section":"cameras"})),
    ))
    .unwrap();
    assert_eq!(state["cameras"][0]["name"], "renderCam_main");
    session.ok(
        "scene_camera",
        json!({"action":"select","camera":"/Hidden/renderCam_main"}),
    );
    assert_eq!(session.app.settings["focalLength"], 40.);
    assert!((session.app.number("focusDistance", 0.) - 1.69).abs() < 1e-5);
    assert_eq!(session.app.settings["fStop"], 8.);
    session.ok("scene_camera", json!({"action":"capture_shutter"}));
    assert!(session.app.shutter_geometry.is_some());
    session.ok("scene_camera", json!({"action":"capture_motion"}));
    assert!(session.app.motion_reference.is_some());
    let result:Value=serde_json::from_str(&text(&session.ok("edit_light",json!({"action":"add","values":{"name":"MCP light","intensity":12,"position":[0,2,3],"lightGroup":3}})))).unwrap();
    let light = result["light"].as_u64().unwrap() as usize;
    let before = session.app.doc.triangles.len();
    session.refused(
        "edit_light",
        json!({"action":"set","light":light,"values":{"size":[0,1],"intensity":100}}),
    );
    assert_eq!(
        crate::editor_lights::AreaLight::read(&session.app.doc, light)
            .unwrap()
            .intensity,
        12.
    );
    session.ok(
        "edit_light",
        json!({"action":"set","light":light,"values":{"enabled":false}}),
    );
    assert_eq!(session.app.doc.triangles.len(), before - 2);
    assert_eq!(
        crate::pathtrace::light_group(&session.app.doc.materials[light]),
        3
    );
    let model = crate::models::all(&session.app.doc)[0].clone();
    session.ok("edit_model",json!({"action":"set","model":model.id,"name":"Moved through MCP","position":[2,3,4],"rotation":[0,15,0],"scale":[1,2,1]}));
    let moved = crate::models::all(&session.app.doc)[0].clone();
    assert_eq!(moved.position(), [2., 3., 4.]);
    assert_eq!(moved.name, "Moved through MCP");
    session.ok(
        "material_properties",
        json!({"action":"set","material":0,"values":{"lightGroup":2,"lightMask":257}}),
    );
    assert_eq!(
        crate::pathtrace::light_mask(&session.app.doc.materials[0]),
        257
    );
    session.ok("edit_light", json!({"action":"remove","light":light}));
}

#[test]
fn application_files_textures_environments_and_luts_need_no_dialogs() {
    let mut session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    let image = folder.path().join("map.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([128, 64, 32, 255]))
        .save(&image)
        .unwrap();
    session.ok("material_texture",json!({"action":"load","material":0,"input":"base_color","path":image,"options":{"channel":"r","uvSet":1,"uvTransform":[2,3,0.1,0.2],"colorSpace":"linear"}}));
    let texture = session.app.doc.materials[0]["inputs"]["base_color"]["texture"].clone();
    assert_eq!(texture["texcoord"], 1);
    assert_eq!(texture["channel"], 0);
    assert_eq!(texture["scale"], json!([2., 3.]));
    session.refused(
        "material_texture",
        json!({"action":"configure","material":0,"input":"base_color","options":{"uvSet":3}}),
    );
    assert_eq!(
        session.app.doc.materials[0]["inputs"]["base_color"]["texture"],
        texture
    );
    session.ok("environment", json!({"action":"load","path":image}));
    assert!(session.app.assets.environment.is_some());
    session.ok("environment", json!({"action":"load_ao","path":image}));
    assert!(session.app.settings["rustAoTexture"]["data"].is_string());
    let lut = folder.path().join("identity.cube");
    std::fs::write(
        &lut,
        "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
    )
    .unwrap();
    session.ok("display_transform", json!({"action":"load_lut","path":lut}));
    assert!(session.app.settings["rustDisplayLut"].is_object());
    let project = folder.path().join("checkpoint.beaver");
    session.ok("project", json!({"action":"save","path":project}));
    assert!(!session.app.unsaved);
    let preset = folder.path().join("render.json");
    session.ok("project", json!({"action":"save_preset","path":preset}));
    session.refused("project", json!({"action":"save_preset","path":preset}));
    let saved: Value = serde_json::from_slice(&std::fs::read(&preset).unwrap()).unwrap();
    assert_eq!(saved["beaverPreset"]["scope"], "render-settings");
    assert!(saved["rustCamera"].is_null());
    session.ok(
        "material_texture",
        json!({"action":"clear","material":0,"input":"base_color"}),
    );
    session.refused("project", json!({"action":"open","path":project}));
    session.ok(
        "project",
        json!({"action":"open","path":project,"discard_unsaved":true}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.app.import_in_progress() {
        assert!(Instant::now() < deadline);
        session.frame();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        session.app.doc.materials[0]["inputs"]["base_color"]["texture"],
        texture
    );
    assert!(session.app.assets.environment.is_some());
    session.ok("edit_model", json!({"action":"add_effect","path":image}));
    let layer = session.app.selected_model.unwrap();
    session.ok("edit_model", json!({"action":"remove_layer","model":layer}));
    session.ok("display_transform", json!({"action":"clear_lut"}));
    session.ok("environment", json!({"action":"clear"}));
    assert!(session.app.assets.environment.is_none());
}

#[test]
fn application_tools_respect_access_and_busy_guards() {
    let mut locked = Session::with_plugins(Some(
        json!({"enabled":[super::MANIFEST.id],"settings":{(super::MANIFEST.id):{"allowChanges":false}}}),
    ));
    locked.ok("get_application_state", json!({}));
    for tool in [
        "project",
        "scene_camera",
        "environment",
        "edit_light",
        "material_texture",
        "material_properties",
        "display_transform",
        "edit_model",
        "animation",
        "export_sequence",
        "render_export",
        "plugin",
        "studio_preset",
    ] {
        assert!(
            locked
                .refused(tool, json!({"action":"anything"}))
                .contains("Allow changes")
        );
    }
    drop(locked);
    let mut session = Session::new();
    session.refused("plugin", json!({"action":"disable","id":"mcp_server"}));
    session.ok("get_scene", json!({}));
    session.ok("plugin", json!({"action":"enable","id":"auto_retopology"}));
    let before = session.app.plugins.mcp_state();
    session.refused(
        "plugin",
        json!({"action":"configure","id":"auto_retopology","values":{"targetFaces":0}}),
    );
    assert_eq!(session.app.plugins.mcp_state(), before);
    session.ok(
        "plugin",
        json!({"action":"configure","id":"auto_retopology","values":{"targetFaces":200,"smoothing":0.7}}),
    );
    session.ok(
        "studio_preset",
        json!({"action":"apply_lighting","name":"Soft Studio"}),
    );
    let lights = crate::editor_lights::all(&session.app.doc);
    assert!(lights.len() >= 3);
    let key = lights
        .iter()
        .find(|(_, l)| l.studio_role.as_deref() == Some("key"))
        .unwrap()
        .0;
    let initial = session.app.number("keyIntensity", 0.);
    session.ok("set_settings", json!({"values":{"keyIntensity":123}}));
    session.ok("undo", json!({}));
    assert_eq!(session.app.number("keyIntensity", 0.), initial);
    session.ok(
        "edit_light",
        json!({"action":"set","light":key,"values":{"intensity":321}}),
    );
    assert_eq!(session.app.number("keyIntensity", 0.), 321.);
    assert!(
        text(&session.ok("get_settings", json!({"keys":["keyIntensity"]})))
            .contains("keyIntensity = 321")
    );
    session.refused("animation", json!({"action":"play"}));
    session.refused(
        "render_export",
        json!({"action":"deep","path":"relative.exr"}),
    );
    session.refused("project", json!({"action":"open","path":"relative.obj"}));
}

#[test]
fn application_exports_and_plugin_jobs_work_over_mcp() {
    let mut session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    session.app.settings["resolution"] = json!(64);
    session.app.settings["pathTraceSamples"] = json!(1);
    session.app.settings["rustFinalBackend"] = json!("cpu");
    for action in ["deep", "layered"] {
        if action == "layered" {
            session.app.settings["rustShaderPreset"] = json!("painted_cinema");
        }
        let path = folder.path().join(format!("{action}.exr"));
        session.ok("render_export", json!({"action":action,"path":path}));
        // Import/camera commands must not replace the scene under a render.
        session.refused("scene_camera", json!({"action":"reset"}));
        // As long as a tool call: a busy CI runner took over 30 s for the layered export.
        let deadline = Instant::now() + Duration::from_secs(120);
        while session.app.output_job.is_some() {
            assert!(Instant::now() < deadline, "{}", session.app.status);
            session.frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(path.is_file(), "{}", session.app.status);
        session.refused("render_export", json!({"action":action,"path":path}));
    }
    session.ok("plugin", json!({"action":"enable","id":"auto_retopology"}));
    session.ok("plugin",json!({"action":"configure","id":"auto_retopology","values":{"targetFaces":200,"iterations":1}}));
    let id = crate::models::all(&session.app.doc)[0].id;
    session.ok(
        "plugin",
        json!({"action":"start","id":"auto_retopology","model":id}),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state = session.app.plugins.mcp_state();
        let plugin = state
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "auto_retopology")
            .unwrap();
        if plugin["state"]["job"].is_null() {
            break;
        }
        assert!(Instant::now() < deadline);
        session.frame();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!session.app.doc.rebuilt.is_empty());
    let path = folder.path().join("retopo.obj");
    session.ok(
        "plugin",
        json!({"action":"export","id":"auto_retopology","model":id,"path":path}),
    );
    assert!(path.is_file());
    session.refused(
        "plugin",
        json!({"action":"export","id":"auto_retopology","model":id,"path":path}),
    );
    let usd = folder.path().join("retopo.usda");
    session.ok(
        "plugin",
        json!({"action":"export","id":"auto_retopology","model":id,"path":usd}),
    );
    assert!(
        std::fs::read_to_string(&usd)
            .unwrap()
            .contains("faceVertexCounts")
    );
    session.ok(
        "plugin",
        json!({"action":"revert","id":"auto_retopology","model":id}),
    );
    assert!(session.app.doc.rebuilt.is_empty());
}

#[test]
fn auto_uv_unwraps_exports_and_reverts_over_mcp() {
    let mut session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    let id = crate::models::all(&session.app.doc)[0].id;
    let uvs = |session: &Session| -> Vec<[[f32; 2]; 3]> {
        session.app.doc.triangles.iter().map(|t| t.uv).collect()
    };
    let before = uvs(&session);
    session.refused(
        "plugin",
        json!({"action":"start","id":"auto_uv","model":id}),
    );
    session.ok("plugin", json!({"action":"enable","id":"auto_uv"}));
    session.refused(
        "plugin",
        json!({"action":"configure","id":"auto_uv","values":{"textureSize":3000}}),
    );
    session.ok(
        "plugin",
        json!({"action":"configure","id":"auto_uv","values":{"chartAngle":40,"textureSize":1024,"padding":2}}),
    );
    session.refused(
        "plugin",
        json!({"action":"revert","id":"auto_uv","model":id}),
    );
    session.ok(
        "plugin",
        json!({"action":"start","id":"auto_uv","model":id}),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let state = loop {
        let state = session.app.plugins.mcp_state();
        let plugin = state
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "auto_uv")
            .unwrap()
            .clone();
        if plugin["state"]["job"].is_null() {
            break plugin;
        }
        assert!(Instant::now() < deadline);
        session.frame();
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(state["state"]["last"]["model"], id, "{state}");
    assert!(
        state["state"]["last"]["summary"]
            .as_str()
            .unwrap()
            .contains("chart")
    );
    assert!(session.app.unsaved);
    assert_ne!(uvs(&session), before);
    for name in ["sphere.usda", "sphere.usdc", "sphere.obj"] {
        let path = folder.path().join(name);
        session.ok(
            "plugin",
            json!({"action":"export","id":"auto_uv","model":id,"path":path}),
        );
        assert!(path.is_file(), "{name}");
        session.refused(
            "plugin",
            json!({"action":"export","id":"auto_uv","model":id,"path":path}),
        );
    }
    session.refused(
        "plugin",
        json!({"action":"export","id":"auto_uv","model":id,"path":folder.path().join("sphere.fbx")}),
    );
    // Retopology leaves a model it did not rebuild alone.
    session.ok("plugin", json!({"action":"enable","id":"auto_retopology"}));
    session.refused(
        "plugin",
        json!({"action":"revert","id":"auto_retopology","model":id}),
    );
    session.ok(
        "plugin",
        json!({"action":"revert","id":"auto_uv","model":id}),
    );
    assert!(session.app.doc.rebuilt.is_empty());
    assert_eq!(uvs(&session), before);
}

#[test]
#[ignore = "Requires the provisioned OpenColorIO Python runtime"]
fn application_prepares_aces_without_initializing_a_panel() {
    let mut session = Session::new();
    assert!(session.app.settings["rustAcesDisplay"].is_null());
    session.ok("display_transform", json!({"action":"aces"}));
    assert_eq!(session.app.settings["viewTransform"], "aces");
    assert!(
        crate::imager::Cache::default()
            .display(&session.app.settings["rustAcesDisplay"])
            .is_some()
    );
    let state: Value = serde_json::from_str(&text(
        &session.ok("get_application_state", json!({"section":"display"})),
    ))
    .unwrap();
    assert!(state["display"]["rustAcesDisplay"]["displays"].is_object());
    assert!(state["display"]["rustAcesDisplay"]["data"].is_null());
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
    // Inputs without textures, such as the thin-walled switch, are reachable too.
    assert_eq!(
        material["inputs"]["geometry_thin_walled"]["value"],
        json!([0.0, 0.0, 0.0])
    );
    session.ok(
        "set_material",
        json!({"material": 0, "inputs": {"geometry_thin_walled": 1}}),
    );
    let material: Value =
        serde_json::from_str(&text(&session.ok("get_material", json!({"material": 0})))).unwrap();
    assert_eq!(
        material["inputs"]["geometry_thin_walled"]["value"],
        json!([1.0, 1.0, 1.0])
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

    session.ok("undo", json!({"steps": 4}));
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

#[test]
fn render_pause_resume_and_cancel_round_trip_over_mcp() {
    let mut session = Session::new();
    assert!(text(&session.ok("pause_render", json!({}))).contains("No render"));
    assert!(text(&session.ok("resume_render", json!({}))).contains("No render"));
    let mut request = crate::render_job::tests::request();
    request.samples = crate::render_job::MAX_SAMPLES;
    request.size = [24, 24];
    request.full_render = true;
    session.app.output_job = Some(crate::render_job::RenderJob::start(request, None));
    session.ok("pause_render", json!({}));
    session.ok("pause_render", json!({}));
    let state: Value = serde_json::from_str(&text(
        &session.ok("get_application_state", json!({"section":"status"})),
    ))
    .unwrap();
    assert_eq!(state["status"]["rendering"]["paused"], true);
    assert_eq!(state["status"]["rendering"]["targetSamples"], 65_536);
    let started = Instant::now();
    let progress = session.ok("get_render", json!({"wait_seconds":600}));
    assert!(text(&progress).contains("Render paused"));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "paused progress should return immediately"
    );
    session.refused("edit_model", json!({"action":"select","model":0}));
    session.ok("resume_render", json!({}));
    assert!(!session.app.output_job.as_ref().unwrap().is_paused());
    session.ok("pause_render", json!({}));
    session.ok("cancel_render", json!({}));
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.app.output_job.is_some() {
        assert!(Instant::now() < deadline);
        session.frame();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(session.app.status.contains("cancelled"));
}
