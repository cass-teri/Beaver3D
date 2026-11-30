use eframe::egui;
use serde_json::json;
/// Export actual egui triangles and font textures for offline visual QA.
pub(crate) fn export_meshes(
    ctx: &egui::Context,
    frames: &[egui::FullOutput],
    size: egui::Vec2,
    name: &str,
) {
    let textures: Vec<_> = frames
        .iter()
        .flat_map(|f| &f.textures_delta.set)
        .map(|(id, delta)| {
            let egui::ImageData::Color(image) = &delta.image;
            json!({"id":format!("{id:?}"),"size":image.size,"pos":delta.pos,
                "pixels":image.pixels.iter().map(|p| p.to_array()).collect::<Vec<_>>()})
        })
        .collect();
    let output = frames.last().unwrap();
    let meshes: Vec<_> = ctx.tessellate(output.shapes.clone(),output.pixels_per_point).iter().filter_map(|c| {
            if let egui::epaint::Primitive::Mesh(mesh)=&c.primitive {
                Some(json!({"clip":[c.clip_rect.min.x,c.clip_rect.min.y,c.clip_rect.max.x,c.clip_rect.max.y],
                    "texture":format!("{:?}",mesh.texture_id),"indices":mesh.indices,
                    "vertices":mesh.vertices.iter().map(|v| json!([v.pos.x,v.pos.y,v.uv.x,v.uv.y,v.color.to_array()])).collect::<Vec<_>>()}))
            } else { None }
        }).collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ui-qa");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join(format!("{name}.json")),
        serde_json::to_vec(&json!({"size":[size.x,size.y],"textures":textures,"meshes":meshes}))
            .unwrap(),
    )
    .unwrap();
}
