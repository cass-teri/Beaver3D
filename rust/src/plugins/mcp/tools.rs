//! The MCP tools Beaver3D offers: names, descriptions and input schemas.
//! Shared by the `--mcp` bridge (which lists them) and the plugin (which
//! runs them in the app).

use serde_json::{Value, json};

pub(crate) const SERVER_NAME: &str = "beaver3d";

pub(crate) const INSTRUCTIONS: &str = "Beaver3D is a desktop path tracer with OpenPBR materials. \
These tools act on the scene open in the running Beaver3D app, whose MCP Server plugin must be on.\n\
A good loop: get_scene, then get_settings for the groups you need, then render a small preview \
(width 512-768, samples 16-128) and look at the image and its statistics. Adjust with \
set_settings, set_material or set_camera, and render again. Use compare_to_reference to measure \
progress toward a target image, and undo to back out a change. Renders show in the app's Render \
pane; full-size renders with many samples can take minutes, so iterate on previews and render \
full size at the end. Colours are linear RGB; exposure is in stops. Give each change a short \
reason: the user sees it in the plugin's activity log. Use get_application_state for status, \
authored cameras, lights, models and background jobs. Use the application tools for project \
files, textures, environments, display setup, animation, export and plugins. Control Beaver3D \
exclusively through MCP; do not use desktop input or file dialogs. If a capability is missing, \
report that gap. Application operations clear value undo history; save project checkpoints \
before structural changes.";

const REASON: &str =
    "One short line explaining the change, shown to the user in Beaver3D's activity log.";

fn wait_seconds(default: u32) -> Value {
    json!({
        "type": "number", "minimum": 0, "maximum": 600, "default": default,
        "description": "How long to wait for the render to finish before returning its progress. Keep it under 55 s for Claude Desktop."
    })
}

fn image_options() -> [(&'static str, Value); 2] {
    [
        (
            "max_edge",
            json!({"type": "integer", "minimum": 128, "maximum": 2048, "default": 1024,
                   "description": "Longest edge of the returned image in pixels."}),
        ),
        (
            "format",
            json!({"type": "string", "enum": ["jpeg", "png"], "default": "jpeg",
                   "description": "jpeg is smaller; png is lossless and keeps transparency."}),
        ),
    ]
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn with_image_options(mut properties: Value) -> Value {
    for (key, value) in image_options() {
        properties[key] = value;
    }
    properties
}

/// Tools that change the scene, its files or the user's disk. They are
/// refused while the plugin's "Allow changes" switch is off.
pub(crate) const CHANGING: &[&str] = &[
    "set_settings",
    "set_camera",
    "set_material",
    "undo",
    "load_preset",
    "save_render",
    "project",
    "scene_camera",
    "environment",
    "edit_light",
    "edit_model",
    "material_texture",
    "display_transform",
    "animation",
    "export_sequence",
    "render_export",
    "plugin",
    "studio_preset",
    "material_properties",
    "send_to_app",
];

pub(crate) fn list() -> Value {
    let mut tools = vec![
        json!({
            "name": "get_scene",
            "description": "Summary of the scene open in Beaver3D: name, size, models, materials (index, name and main OpenPBR values), lights, camera, final output size, and the state of the last render. Start here.",
            "inputSchema": schema(json!({}), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "get_settings",
            "description": "Render settings with their current value, default, accepted range and meaning. Values are what the renderer uses now, defaults filled in. Groups: output, sampling, transport, denoise, camera, lighting, environment, display, post, look, preview.",
            "inputSchema": schema(json!({
                "group": {"type": "string", "enum": ["output", "sampling", "transport", "denoise", "camera", "lighting", "environment", "display", "post", "look", "preview"], "description": "Only this group."},
                "keys": {"type": "array", "items": {"type": "string"}, "description": "Only these keys."},
                "include_other": {"type": "boolean", "default": false, "description": "Also list stored keys outside the catalogue. Large baked data is summarized."}
            }), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "set_settings",
            "description": "Change render settings. values maps keys from get_settings to new JSON values; null restores a default. Values are checked against each setting's type and range, and nothing changes if any is invalid. The viewport updates at once and the next render uses the new values. Changes are saved with the project, not as the user's defaults, and undo reverts them.",
            "inputSchema": schema(json!({
                "values": {"type": "object", "description": "Setting key → new value, e.g. {\"exposure\": 1, \"viewTransform\": \"aces\"}."},
                "reason": {"type": "string", "description": REASON}
            }), &["values"]),
        }),
        json!({
            "name": "set_camera",
            "description": "Move the camera. Angles are radians: yaw orbits around the subject, pitch tilts (-1.56 to 1.56), roll banks. distance is the orbit distance in framing units (the scene spans about 2); pan shifts the view [x, y]. With relative true, values are added to the current camera. Lens values (focalLength, fStop, focusDistance, depthOfField) are render settings.",
            "inputSchema": schema(json!({
                "yaw": {"type": "number"}, "pitch": {"type": "number"}, "roll": {"type": "number"},
                "distance": {"type": "number"},
                "pan": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                "relative": {"type": "boolean", "default": false},
                "reason": {"type": "string", "description": REASON}
            }), &[]),
        }),
        json!({
            "name": "get_material",
            "description": "Every OpenPBR input of one material: value, default, and texture if one is bound. material is an index or exact name from get_scene.",
            "inputSchema": schema(json!({
                "material": {"type": ["integer", "string"]}
            }), &["material"]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "set_material",
            "description": "Change OpenPBR inputs of one material. inputs maps input names from get_material (base_color, specular_roughness, transmission_weight, coat_weight, emission_luminance, ...) to a number or linear [r, g, b]; null restores the default. When an input has a texture, its value multiplies the texture.",
            "inputSchema": schema(json!({
                "material": {"type": ["integer", "string"], "description": "Index or exact name."},
                "inputs": {"type": "object"},
                "reason": {"type": "string", "description": REASON}
            }), &["material", "inputs"]),
        }),
        json!({
            "name": "render",
            "description": "Render the scene with the final-render settings and return the image with exposure statistics (and the error against the reference image, if one is set). width and samples apply to this render only: use small values (width 512-768, samples 16-128) while iterating, and omit both for the Output panel's full size and samples. Denoising starts at rustDenoiseStart samples. The render shows in Beaver3D's Render pane. If it is still running after wait_seconds, returns progress; call get_render to keep waiting.",
            "inputSchema": schema(with_image_options(json!({
                "width": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Output width for this render; height follows the aspect ratio."},
                "samples": {"type": "integer", "minimum": 1, "maximum": 65536, "description": "Samples per pixel for this render."},
                "wait_seconds": wait_seconds(45)
            })), &[]),
        }),
        json!({
            "name": "get_render",
            "description": "The current render: the finished image with statistics, or while rendering, progress and the latest progressive image. Waits up to wait_seconds for a running render to finish.",
            "inputSchema": schema(with_image_options(json!({
                "wait_seconds": wait_seconds(0),
                "include_progress_image": {"type": "boolean", "default": true, "description": "While rendering, include the latest progressive image."}
            })), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "pause_render",
            "description": "Pause the running final render after in-flight work finishes, preserving its accumulated samples and preview. Also applies to sequence and EXR renders. Use resume_render to continue.",
            "inputSchema": schema(json!({}), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "resume_render",
            "description": "Resume a paused render from its accumulated samples.",
            "inputSchema": schema(json!({}), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "cancel_render",
            "description": "Cancel the running render.",
            "inputSchema": schema(json!({}), &[]),
        }),
        json!({
            "name": "compare_to_reference",
            "description": "Compare the last finished render with a reference image file (PNG, JPEG, TIFF, EXR or HDR) on this computer. Returns mean absolute error per channel (0-255), the exposure difference in stops, a side-by-side image (render | reference) and a difference heat map (black = match). The path is remembered, and later renders report their error against it.",
            "inputSchema": schema(json!({
                "path": {"type": "string", "description": "Reference image path. Optional after the first call."},
                "fit": {"type": "string", "enum": ["cover", "stretch"], "default": "cover", "description": "cover crops the reference's centre to the render's aspect ratio; stretch resizes it."},
                "max_edge": {"type": "integer", "minimum": 128, "maximum": 2048, "default": 768}
            }), &[]),
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "undo",
            "description": "Revert the most recent changes made through MCP (settings, camera, materials, presets), newest first.",
            "inputSchema": schema(json!({
                "steps": {"type": "integer", "minimum": 1, "maximum": 50, "default": 1}
            }), &[]),
        }),
        json!({
            "name": "load_preset",
            "description": "Apply a Beaver3D render-settings preset file (JSON with beaverPreset.scope \"render-settings\"), such as rust/presets/OpenPBR-Playground-Final.json. It merges into the current settings and keeps the camera, lights, geometry and materials. undo reverts it.",
            "inputSchema": schema(json!({
                "path": {"type": "string"},
                "reason": {"type": "string", "description": REASON}
            }), &["path"]),
        }),
        json!({
            "name": "save_render",
            "description": "Save the last finished render: .png (display-referred, with alpha for transparent renders) or .exr (linear radiance, when the render produced it). Existing files are kept unless overwrite is true.",
            "inputSchema": schema(json!({
                "path": {"type": "string", "description": "Absolute path ending in .png or .exr."},
                "overwrite": {"type": "boolean", "default": false}
            }), &["path"]),
        }),
    ];
    tools.extend(application_tools());
    json!({ "tools": tools })
}

fn application_tools() -> Vec<Value> {
    let string = || json!({"type":"string"});
    let integer = || json!({"type":"integer", "minimum":0});
    let mut out = vec![json!({
        "name":"get_application_state",
        "description":"Inspect app status, import/render progress, warnings, project path, all authored cameras and lens metadata, full light data, model transforms, display configuration, animation and export jobs, and plugins. No screen access is needed. section limits the response; cameras includes cameras hidden in the USD hierarchy.",
        "inputSchema":schema(json!({"section":{"type":"string","enum":["all","status","cameras","lights","models","display","animation","export","plugins"]}}), &[]),
        "annotations":{"readOnlyHint":true}
    })];
    let specs = [
        (
            "project",
            "Open/import or append any supported scene/project, cancel an import, save a portable project/preset, persist output defaults, or reevaluate USD frame/variants/subdivision. Open/append/reevaluate run asynchronously: poll get_application_state. Existing save paths require overwrite=true; replacing unsaved work requires discard_unsaved=true. reevaluate values accepts time, subdivisionLevels, variants [{prim,set,value}]; unavailable with moved/appended models or FBX animation. Paths are absolute.",
            vec![
                "open",
                "append",
                "cancel_import",
                "save",
                "save_preset",
                "save_defaults",
                "reevaluate",
            ],
            json!({"path":string(),"overwrite":{"type":"boolean"},"discard_unsaved":{"type":"boolean"},"values":{"type":"object"}}),
        ),
        (
            "scene_camera",
            "Select an authored camera by exact path/name or index from get_application_state cameras, applying transform and lens metadata. frame frames the asset; reset restores default orbit. capture_shutter captures camera and geometry for motion blur; capture_motion captures an Info motion-vector reference. Subsequent set_camera and set_settings refine the view.",
            vec![
                "select",
                "frame",
                "reset",
                "capture_shutter",
                "capture_motion",
            ],
            json!({"camera":{"type":["string","integer"]}}),
        ),
        (
            "environment",
            "Load an HDR/EXR/image environment from an absolute path, install the bundled studio environment, clear it, or reset imported environment transforms. load_ao/clear_ao control the Direct Lighting AO texture. Rotation/intensity/tint remain available through set_settings.",
            vec![
                "load",
                "studio",
                "clear",
                "reset_transform",
                "load_ao",
                "clear_ao",
            ],
            json!({"path":string()}),
        ),
        (
            "material_properties",
            "Rename a surface or set its light linking. material is an index/exact name; values supports name, lightGroup (integer 1..8), lightMask (integer bit mask 0..511, bits 0..7 groups, bit 8 environment). Use set_material for all OpenPBR values and material_texture for maps.",
            vec!["set"],
            json!({"material":{"type":["integer","string"]},"values":{"type":"object"}}),
        ),
        (
            "edit_light",
            "Add, update or remove an editor area/studio light, or update imported analytic light emission. light is a material index from get_application_state lights. values is a partial object: name, position[3], target[3], size[2], color[3], intensity, enabled, lightGroup (1..8). Studio intensity updates key/fill/rim settings. Imported lights accept color, intensity, enabled and lightGroup.",
            vec!["add", "set", "remove"],
            json!({"light":integer(),"values":{"type":"object"}}),
        ),
        (
            "edit_model",
            "Select/rename/transform a model using world position[3], Euler rotation[3] in degrees, scale[3]; add_matte/add_effect create camera-aligned image layers from path, remove_layer removes an image layer. model is an id from get_application_state models. Ordinary geometry is preserved.",
            vec!["select", "set", "add_matte", "add_effect", "remove_layer"],
            json!({"model":integer(),"name":string(),"position":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"rotation":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"scale":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"path":string()}),
        ),
        (
            "material_texture",
            "Attach, clear or configure an OpenPBR input texture without a file dialog. material is an index/exact name; input is an input from get_material. options contains colorSpace (sRGB/linear), uvSet (0/1), channel (r/g/b/a/rgb), and uvTransform [scaleU,scaleV,offsetU,offsetV]. Embedded image data is retained; attaching replaces only the selected map.",
            vec!["load", "clear", "configure"],
            json!({"material":{"type":["integer","string"]},"input":string(),"path":string(),"options":{"type":"object"}}),
        ),
        (
            "display_transform",
            "Prepare and select ACES or an OCIO display transform, load or clear a .cube LUT. aces bakes the built-in config; ocio takes path and optional display/view/input space. inspect available choices with get_application_state display. This removes the need to initialize display tables through the UI.",
            vec!["aces", "ocio", "load_lut", "clear_lut"],
            json!({"path":string(),"display":string(),"view":string(),"input":string()}),
        ),
        (
            "animation",
            "Inspect via get_application_state animation; seek a frame, play/pause, select a track or take, configure range/playback, mute/solo tracks, or start a frame sequence into an absolute new directory. Configure values: start/end integer frames, step positive integer, exr boolean, speed (0.01..100), reverse boolean, repeat once/loop/ping_pong, muted/solo boolean. Sequence start returns immediately; poll render progress. Track/take are zero-based. turntable configures a procedural track, including static models: values enabled boolean (false restores the starting pose), mode model/camera, model id, axis x/y/z (model world axis; camera orbits horizontally), degrees signed sweep (default 360), start/end integer frames (default 0..119), fps 0.1..240 (default 24). Closing view is omitted for seamless loops. Scrub/play/render_sequence also work without imported animation; live tracks follow the turntable time.",
            vec![
                "seek",
                "play",
                "pause",
                "configure",
                "render_sequence",
                "turntable",
            ],
            json!({"frame":{"type":"number"},"track":integer(),"take":integer(),"values":{"type":"object"},"path":string()}),
        ),
        (
            "export_sequence",
            "Encode a rendered sequence folder (source with sequence.json) into a new GIF/MP4 at path, or cancel encoding. format gif/mp4; fps 0.1..240, width 1..8192, looping boolean. Runs asynchronously; get_application_state export reports progress and completion/errors. Existing files are protected.",
            vec!["start", "cancel"],
            json!({"source":string(),"path":string(),"format":{"type":"string","enum":["gif","mp4"]},"fps":{"type":"number"},"width":integer(),"looping":{"type":"boolean"}}),
        ),
        (
            "render_export",
            "Start a deep or Painted Cinema layered OpenEXR render to a new absolute .exr path, without a file dialog. Uses the current final settings; polls/cancels through get_render/cancel_render. Availability is reported in get_application_state status.",
            vec!["deep", "layered"],
            json!({"path":string()}),
        ),
        (
            "plugin",
            "Enable/disable/configure a built-in plugin; auto_retopology and auto_uv support start/cancel/revert/export for a model id. id is auto_retopology, auto_uv or mcp_server (MCP cannot disable itself). values are plugin settings shown by get_application_state plugins. auto_uv lays out new UVs (charts cut along sharp edges, material borders and curvature, packed per material or shared into 0-1); on a retopologized model it keeps the rebuilt quads, and revert restores the UVs from before. Export writes the model's rebuilt or unwrapped mesh with its quads and UVs to a new .usda/.usd/.usdc (USD with OpenPBR materials, texture maps not included) or .obj path. Inspect plugin job progress and the last result through get_application_state plugins.",
            vec![
                "enable",
                "disable",
                "configure",
                "start",
                "cancel",
                "revert",
                "export",
            ],
            json!({"id":string(),"values":{"type":"object"},"model":integer(),"path":string()}),
        ),
        (
            "send_to_app",
            "Send models back to ZBrush through GoZ or to Substance 3D Painter, as File > Send to ZBrush/Painter does, without dialogs. models is a list of model ids from get_application_state models (default: all models for zbrush; for painter, the models of the first linked Painter project, else all). zbrush: models imported from ZBrush update their SubTools (only vertex positions are rewritten when the topology is unchanged, so ZBrush can keep subdivision levels); others become new SubTools and are linked to them; ZBrush is asked to load them. painter: models imported from one .spp replace that project's mesh, preserving its current editable layers, masks, generators and shader settings. The Painter plugin uses project identities and does not require remote scripting. Sending fails rather than remove a Texture Set. Linked returns transfer geometry only. new_project=true or unlinked models create a new Painter project with textures and OpenPBR materials in editable Beaver3D groups (Painter 12.1+, remote scripting required); this does not reconstruct native Painter authoring data. Maps on shader-only parameters are retained as labelled data channels and reported. Painter projects are never saved. Runs in the background: poll get_application_state status.send; cancel stops waiting and leaves the other app open.",
            vec!["zbrush", "painter", "cancel"],
            json!({"models":{"type":"array","items":{"type":"integer","minimum":0}},"new_project":{"type":"boolean","default":false}}),
        ),
        (
            "studio_preset",
            "List/apply/capture/remove named lighting presets or load/save a full studio JSON preset. Lighting presets include the environment; studio presets include camera, settings and studio rig. Render-settings presets preserving the scene are available through project save_preset. Existing output files require overwrite=true.",
            vec![
                "list",
                "apply_lighting",
                "capture_lighting",
                "remove_lighting",
                "load",
                "save",
            ],
            json!({"name":string(),"path":string(),"overwrite":{"type":"boolean"}}),
        ),
    ];
    for (name, description, actions, mut properties) in specs {
        properties["action"] = json!({"type":"string","enum":actions});
        properties["reason"] = json!({"type":"string","description":REASON});
        out.push(json!({"name":name,"description":format!("{description} Application operations clear earlier value undo history; save a project checkpoint before structural changes."),"inputSchema":schema(properties, &["action"])}));
    }
    out
}

pub(crate) fn exists(name: &str) -> bool {
    list()["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name))
}

/// A tool result with one text block.
pub(crate) fn text(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": false})
}

/// A failed tool call, reported to the model rather than as a protocol error.
pub(crate) fn error(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_have_object_schemas_and_unique_names() {
        let list = list();
        let tools = list["tools"].as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{}", tool["name"]);
            assert!(tool["description"].as_str().unwrap().len() > 20);
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tools.len());
        assert!(CHANGING.iter().all(|name| exists(name)));
        for tool in tools {
            let name = tool["name"].as_str().unwrap();
            if super::super::application::is_tool(name) {
                assert!(
                    name == "get_application_state" || CHANGING.contains(&name),
                    "{name} must honor Allow changes"
                );
            }
        }
        assert!(!exists("format_disk"));
    }
}
