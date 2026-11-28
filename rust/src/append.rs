//! Completed imports are merged atomically; the current scene remains live while loading.
use super::*;

pub(crate) const SCENE_FORMATS: &[(&str, SceneFormat)] = &[
    ("usd", SceneFormat::Sdk),
    ("usda", SceneFormat::Sdk),
    ("usdc", SceneFormat::Sdk),
    ("usdz", SceneFormat::Sdk),
    ("blend", SceneFormat::Sdk),
    ("spp", SceneFormat::Sdk),
    ("obj", SceneFormat::Obj),
    ("fbx", SceneFormat::Fbx),
    ("goz", SceneFormat::GoZ),
    ("GoZ", SceneFormat::GoZ),
    ("beavergoz", SceneFormat::GoZList),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SceneFormat {
    Sdk,
    Obj,
    Fbx,
    GoZ,
    GoZList,
    Project,
}

impl SceneFormat {
    pub(crate) fn detect(path: &Path) -> Option<Self> {
        if path.is_dir() {
            return Some(Self::Project);
        }
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("beaver") {
            return Some(Self::Project);
        }
        SCENE_FORMATS.iter().find_map(|(candidate, format)| {
            extension.eq_ignore_ascii_case(candidate).then_some(*format)
        })
    }

    /// The scene, its studio settings and importer warnings.
    fn load(self, path: &Path) -> Result<(Document, Value, Vec<String>), String> {
        match self {
            Self::Project => {
                Document::load(path).map(|(document, settings)| (document, settings, vec![]))
            }
            Self::Obj => {
                obj::load(path).map(|(document, warnings)| (document, settings(), warnings))
            }
            Self::Fbx => {
                fbx::load(path).map(|(document, warnings)| (document, settings(), warnings))
            }
            _ => unreachable!("Handled by the dedicated scene loaders"),
        }
    }
}

impl Document {
    pub fn append_model(&mut self, mut incoming: Document) -> Result<(), String> {
        self.validate()?;
        incoming.validate()?;
        let bounds = self.bounds();
        let first = models::all(self)
            .last()
            .map_or(Some(1), |model| model.id.checked_add(1))
            .ok_or("Too many model groups")?;
        models::ensure(&mut incoming);
        let groups = models::all(&incoming);
        let remap = groups
            .into_iter()
            .enumerate()
            .map(|(index, mut model)| {
                let original = model.id;
                model.id = first
                    .checked_add(index as u64)
                    .ok_or("Too many model groups")?;
                Ok((original, model))
            })
            .collect::<Result<std::collections::BTreeMap<_, _>, &str>>()?;
        for material in &mut incoming.materials {
            if let Some(model) = models::read(material) {
                material["beaverModel"] = json!(remap[&model.id]);
            }
        }
        // Rebuilt models keep their originals; their slots are model-relative.
        incoming.rebuilt.retain_mut(|record| {
            let Some(model) = remap.get(&record.model) else {
                return false;
            };
            record.model = model.id;
            record.placement.id = model.id;
            true
        });
        models::ensure(self);
        let offset = self.materials.len();
        for animation in &mut incoming.animations {
            for (_, slot) in &mut animation.slots {
                *slot += offset;
            }
        }
        self.animations.extend(incoming.animations);
        for triangle in &mut incoming.triangles {
            triangle.material += offset;
        }
        self.materials.extend(incoming.materials);
        self.triangles.extend(incoming.triangles);
        self.framing_bounds = Some(bounds);
        self.rebuilt.extend(incoming.rebuilt);
        self.appended_models.push(incoming.name);
        self.appended_models.extend(incoming.appended_models);
        Ok(())
    }
}
fn merge_scene(
    current: &mut Document,
    assets: &mut SceneAssets,
    incoming: Document,
    incoming_assets: SceneAssets,
) -> Result<(), String> {
    if assets.materials.len() != current.materials.len()
        || incoming_assets.materials.len() != incoming.materials.len()
    {
        return Err("Incomplete material assets".into());
    }
    let name = incoming.name.clone();
    current.append_model(incoming)?;
    assets.materials.extend(incoming_assets.materials);
    assets.warnings.extend(
        incoming_assets
            .warnings
            .into_iter()
            .map(|w| format!("{name}: {w}")),
    );
    Ok(())
}
pub(crate) enum LocalScene {
    Mesh {
        path: PathBuf,
        doc: Box<Document>,
        assets: SceneAssets,
        settings: Value,
        project: bool,
    },
    GoZ(goz::Transfer),
}

pub(crate) struct LocalImport {
    pub append: bool,
    receiver: std::sync::mpsc::Receiver<Result<LocalScene, String>>,
}

impl BeaverApp {
    pub(crate) fn open_scene(&mut self, path: PathBuf, append: bool) {
        let Some(format) = SceneFormat::detect(&path) else {
            self.status =
                "Choose a USD, Blender, Painter, OBJ, FBX, GoZ, GoZ transfer list, or Beaver3D project."
                    .into();
            return;
        };
        match format {
            SceneFormat::Sdk => {
                if !self.prepare_import(append) {
                    return;
                }
                self.append_import = append;
                let options = usd::import_options(
                    serde_json::json!({}),
                    self.max_subdivision_level(),
                    self.adaptive_lod_bias(),
                    self.udim_tile_size(),
                );
                self.usd_job = Some(if append {
                    usd::Job::append(path, options)
                } else {
                    usd::Job::start(path, options)
                });
            }
            SceneFormat::GoZ => self.receive_goz(vec![path], append),
            SceneFormat::GoZList => self.start_local_import(append, move || {
                goz::read_transfer(goz::object_paths(&path)?).map(LocalScene::GoZ)
            }),
            SceneFormat::Obj | SceneFormat::Fbx | SceneFormat::Project => {
                self.start_local_import(append, move || {
                    let (mut doc, settings, warnings) = format.load(&path)?;
                    if append {
                        // Keep the destination's studio rig and GoZ links.
                        for material in &mut doc.materials {
                            if let Some(fields) = material.as_object_mut() {
                                fields.remove("beaverGoZSource");
                                if fields
                                    .get("beaverEditorLight")
                                    .is_some_and(|light| light["studio_role"].is_string())
                                {
                                    fields.remove("beaverEditorLight");
                                }
                            }
                        }
                    }
                    let mut assets = SceneAssets::new(&doc);
                    assets.warnings.extend(warnings);
                    Ok(LocalScene::Mesh {
                        path,
                        doc: Box::new(doc),
                        assets,
                        settings,
                        project: format == SceneFormat::Project,
                    })
                })
            }
        }
    }

    fn prepare_import(&mut self, append: bool) -> bool {
        if append && self.import_in_progress() {
            self.status = "Wait for the current import to finish before appending.".into();
            return false;
        }
        self.painter_retry = None;
        self.pause_animation();
        if !append {
            self.timeline = Default::default();
        }
        if !append {
            self.restore_usd_backup();
            self.usd_job = None;
            self.local_import = None;
            self.reset_refinement();
            self.texture = None;
            self.model_drag = None;
            self.light_drag = None;
        }
        self.status = if append {
            "Opening model to append…".into()
        } else {
            "Opening scene…".into()
        };
        true
    }

    pub(crate) fn import_in_progress(&self) -> bool {
        self.local_import.is_some() || self.usd_job.is_some() || self.usd_backup.is_some()
    }

    pub(crate) fn awaiting_import_geometry(&self) -> bool {
        self.local_import.as_ref().is_some_and(|job| !job.append)
            || (!self.append_import
                && self.usd_backup.is_none()
                && self
                    .usd_job
                    .as_ref()
                    .is_some_and(|job| job.recent_source.is_some()))
    }

    pub(crate) fn receive_goz(&mut self, paths: Vec<PathBuf>, append: bool) {
        if !paths.is_empty() {
            self.start_local_import(append, move || {
                goz::read_transfer(paths).map(LocalScene::GoZ)
            });
        }
    }

    pub(crate) fn start_local_import(
        &mut self,
        append: bool,
        load: impl FnOnce() -> Result<LocalScene, String> + Send + 'static,
    ) {
        if !self.prepare_import(append) {
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(load());
        });
        self.local_import = Some(LocalImport { append, receiver });
    }

    pub(crate) fn poll_local_import(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.local_import else {
            return;
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The import worker stopped unexpectedly.".into())
            }
        };
        let append = job.append;
        self.local_import = None;
        match result {
            Ok(LocalScene::Mesh { doc, assets, .. }) if append => self.install_append(*doc, assets),
            Ok(LocalScene::Mesh {
                path,
                doc,
                assets,
                settings,
                project,
            }) => self.install_opened_scene(path, *doc, assets, settings, project),
            Ok(LocalScene::GoZ(transfer)) => self.install_goz(transfer, append),
            Err(error) => {
                self.status = format!(
                    "{} failed: {error}",
                    if append { "Append" } else { "Import" }
                )
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn finish_local_import(&mut self) {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self.local_import.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "Local import timed out"
            );
            self.poll_local_import(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    pub(crate) fn cancel_import(&mut self) {
        let local = self.local_import.take();
        let sdk = self.usd_job.take();
        if local.is_some() || sdk.is_some() {
            self.append_import = false;
            self.restore_usd_backup();
            self.status = "Import cancelled.".into();
        }
    }

    pub(crate) fn install_append(&mut self, doc: Document, assets: SceneAssets) {
        let name = doc.name.clone();
        let triangles = doc.triangles.len();
        match merge_scene(&mut self.doc, &mut self.assets, doc, assets) {
            Ok(()) => {
                self.selected_model = models::all(&self.doc).last().map(|m| m.id);
                self.selected_light = None;
                self.model_drag = None;
                self.dirty = true;
                self.unsaved = true;
                self.status = format!(
                    "Appended {name} · {triangles} triangles. Press F to frame all models."
                );
            }
            Err(error) => self.status = format!("Append failed: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_clears_immediately_and_failed_or_cancelled_load_keeps_the_scene() {
        let mut app = crate::model_editor::tests::app();
        let original = app.doc.triangles.len();
        let (release, blocked) = std::sync::mpsc::channel();
        app.start_local_import(false, move || {
            blocked.recv().unwrap();
            Err("Broken mesh".into())
        });
        assert!(app.awaiting_import_geometry());
        assert!(app.texture.is_none());
        release.send(()).unwrap();
        app.finish_local_import();
        assert!(!app.awaiting_import_geometry());
        assert_eq!(app.doc.triangles.len(), original);
        assert!(app.status.contains("Broken mesh"));

        let (release, blocked) = std::sync::mpsc::channel();
        app.start_local_import(true, move || {
            let _ = blocked.recv();
            Err("Discard this result".into())
        });
        assert!(app.import_in_progress());
        assert!(!app.awaiting_import_geometry());
        app.cancel_import();
        let _ = release.send(());
        assert!(!app.import_in_progress());
        assert_eq!(app.doc.triangles.len(), original);
    }

    #[test]
    fn appends_project_as_independent_groups_with_destination_camera_and_settings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Source.beaver");
        let triangle =
            |name: &str| Document::obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3", name.into()).unwrap();
        let mut source = triangle("First");
        source.append_model(triangle("Second")).unwrap();
        let id = models::all(&source).last().unwrap().id;
        models::set_position(&mut source, id, [3., 2., 1.]).unwrap();
        source.save(&path, &json!({"orthographic": true})).unwrap();

        let mut app = crate::model_editor::tests::app();
        let before = app.settings.clone();
        let camera = json!(app.camera);
        let count = app.doc.triangles.len();
        app.open_scene(path.clone(), true);
        app.finish_local_import();

        assert_eq!(app.doc.triangles.len(), count + 2);
        let models = models::all(&app.doc);
        assert_eq!(models.len(), 3);
        assert_eq!(models[1].name, "First");
        assert_eq!(models[2].name, "Second");
        assert_eq!(models[2].position(), [3., 2., 1.]);
        assert_eq!(app.settings, before);
        assert_eq!(json!(app.camera), camera);

        app.open_scene(path, false);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), 2);
        assert_eq!(app.settings["orthographic"], true);
    }

    #[test]
    fn append_preserves_materials_lights_environment_and_framing() {
        let mut doc = Document::sphere();
        let light = editor_lights::add_light(&mut doc);
        let position = editor_lights::AreaLight::read(&doc, light)
            .unwrap()
            .position;
        let bounds = doc.bounds();
        let material_count = doc.materials.len();
        let triangle_count = doc.triangles.len();
        doc.environment = Some(EnvironmentFile {
            filename: "Environment.hdr".into(),
            data: vec![1, 2, 3],
        });
        models::ensure(&mut doc);
        let original_material = doc.materials[0].clone();
        let mut incoming =
            Document::obj("v 10 0 0\nv 11 0 0\nv 10 1 0\nf 1 2 3", "Second".into()).unwrap();
        incoming.triangles[0].uv1 = Some([[0.25, 0.75]; 3]);
        doc.append_model(incoming).unwrap();
        assert_eq!(doc.materials[0], original_material);
        assert_eq!(doc.triangles.len(), triangle_count + 1);
        assert_eq!(doc.triangles.last().unwrap().material, material_count);
        assert_eq!(doc.triangles.last().unwrap().positions[0], [10., 0., 0.]);
        assert_eq!(doc.triangles.last().unwrap().uv1, Some([[0.25, 0.75]; 3]));
        assert_eq!(doc.environment.as_ref().unwrap().data, vec![1, 2, 3]);
        assert_eq!(
            editor_lights::AreaLight::read(&doc, light)
                .unwrap()
                .position,
            position
        );
        assert_eq!(doc.bounds(), bounds);
        assert_ne!(doc.geometry_bounds(), bounds);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Combined.beaver");
        doc.save(&path, &settings()).unwrap();
        let (loaded, _) = Document::load(&path).unwrap();
        assert_eq!(loaded.bounds(), bounds);
        assert_eq!(loaded.appended_models, vec!["Second"]);
        assert_eq!(loaded.triangles.len(), doc.triangles.len());
    }
    #[test]
    fn append_reuses_textures_and_rejects_incomplete_assets_atomically() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/TexturedTriangle.beaver");
        let (mut current, _) = Document::load(&path).unwrap();
        let mut assets = SceneAssets::new(&current);
        let old_image = assets.materials[0]
            .get("base_color")
            .unwrap()
            .gpu_binding()
            .0
            .clone();
        let (incoming, _) = Document::load(&path).unwrap();
        let incoming_assets = SceneAssets::new(&incoming);
        let new_image = incoming_assets.materials[0]
            .get("base_color")
            .unwrap()
            .gpu_binding()
            .0
            .clone();
        let offset = current.materials.len();
        merge_scene(&mut current, &mut assets, incoming, incoming_assets).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &old_image,
            assets.materials[0]
                .get("base_color")
                .unwrap()
                .gpu_binding()
                .0
        ));
        assert!(std::sync::Arc::ptr_eq(
            &new_image,
            assets.materials[offset]
                .get("base_color")
                .unwrap()
                .gpu_binding()
                .0
        ));
        let before = serde_json::to_value(&current).unwrap();
        assert!(
            merge_scene(
                &mut current,
                &mut assets,
                Document::sphere(),
                SceneAssets::default()
            )
            .is_err()
        );
        assert_eq!(serde_json::to_value(&current).unwrap(), before);
        assert_eq!(assets.materials.len(), current.materials.len());
    }

    #[test]
    fn asynchronous_append_publishes_only_a_complete_model_and_can_cancel() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Triangle.usda");
        fs::write(
            &path,
            r#"#usda 1.0
def Mesh "Triangle" {
    point3f[] points = [(0,0,0),(1,0,0),(0,1,0)]
    int[] faceVertexCounts = [3]
    int[] faceVertexIndices = [0,1,2]
    uniform token subdivisionScheme = "none"
}
"#,
        )
        .unwrap();
        for cancel in [false, true] {
            let job = usd::Job::append(path.clone(), serde_json::json!({}));
            if cancel {
                job.cancel();
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                assert!(job.take_preview().is_none());
                if let Some(result) = job.take() {
                    if cancel {
                        assert!(result.is_err());
                    } else {
                        let imported = result.unwrap();
                        assert_eq!(imported.doc.triangles.len(), 1);
                        assert_eq!(
                            imported.doc.materials.len(),
                            imported.assets.materials.len()
                        );
                    }
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "Append worker timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn imports_and_appends_obj_and_fbx_with_their_materials_and_warnings() {
        let temp = tempfile::tempdir().unwrap();
        let obj = temp.path().join("Prop.obj");
        fs::write(
            temp.path().join("Prop.mtl"),
            "newmtl Red\nKd 0.8 0.1 0.1\nmap_Kd lost.png\n",
        )
        .unwrap();
        fs::write(
            &obj,
            "mtllib Prop.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl Red\nf 1 2 3\n",
        )
        .unwrap();
        let fbx = temp.path().join("Panel.FBX");
        fs::write(
            &fbx,
            "; FBX 7.4.0 project file\nObjects:  {\n\tGeometry: 1, \"Geometry::P\", \"Mesh\" {\n\
             \t\tVertices: *9 {\n\t\t\ta: 0,0,0,100,0,0,0,100,0\n\t\t}\n\
             \t\tPolygonVertexIndex: *3 {\n\t\t\ta: 0,1,-3\n\t\t}\n\t}\n\
             \tModel: 2, \"Model::P\", \"Mesh\" {\n\t}\n}\n\
             Connections:  {\n\tC: \"OO\",2,0\n\tC: \"OO\",1,2\n}\n",
        )
        .unwrap();
        assert_eq!(SceneFormat::detect(&fbx), Some(SceneFormat::Fbx));

        let mut app = crate::model_editor::tests::app();
        app.open_scene(obj.clone(), false);
        app.finish_local_import();
        assert_eq!(app.doc.name, "Prop");
        assert_eq!(app.doc.materials[0]["name"], "Red");
        assert!(app.assets.warnings.iter().any(|w| w.contains("lost.png")));
        assert!(app.status.contains("asset warnings"), "{}", app.status);

        let count = app.doc.triangles.len();
        app.open_scene(fbx, true);
        app.finish_local_import();
        assert_eq!(app.doc.triangles.len(), count + 1);
        // FBX centimeters become meters.
        assert_eq!(app.doc.triangles.last().unwrap().positions[1], [1., 0., 0.]);
        let models = models::all(&app.doc);
        assert_eq!(models.last().unwrap().name, "Panel");
    }

    #[test]
    fn invalid_append_leaves_document_unchanged() {
        let mut doc = Document::sphere();
        let before = serde_json::to_value(&doc).unwrap();
        let mut invalid = Document::sphere();
        invalid.triangles[0].material = 100;
        assert!(doc.append_model(invalid).is_err());
        assert_eq!(serde_json::to_value(&doc).unwrap(), before);
    }
}
