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
reason: the user sees it in the plugin's activity log.";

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
pub(crate) const CHANGING: [&str; 6] = [
    "set_settings",
    "set_camera",
    "set_material",
    "undo",
    "load_preset",
    "save_render",
];

pub(crate) fn list() -> Value {
    let tools = vec![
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
    json!({ "tools": tools })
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
        assert!(!exists("format_disk"));
    }
}
