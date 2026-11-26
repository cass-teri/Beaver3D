use super::*;
use tree::tests::write_binary;

fn n(name: &str, props: Vec<Prop>, children: Vec<Node>) -> Node {
    Node {
        name: name.into(),
        props,
        children,
    }
}
fn s(text: &str) -> Prop {
    Prop::Str(text.into())
}
fn i(value: i64) -> Prop {
    Prop::Int(value)
}
fn f(value: f64) -> Prop {
    Prop::Float(value)
}
fn properties(entries: Vec<(&str, Vec<Prop>)>) -> Node {
    n(
        "Properties70",
        vec![],
        entries
            .into_iter()
            .map(|(name, values)| {
                let mut props = vec![s(name), s(""), s(""), s("A")];
                props.extend(values);
                n("P", props, vec![])
            })
            .collect(),
    )
}
fn object(class: &str, id: i64, name: &str, kind: &str, children: Vec<Node>) -> Node {
    n(
        class,
        vec![i(id), s(&format!("{name}\0\u{1}{class}")), s(kind)],
        children,
    )
}
fn link(child: i64, parent: i64, property: Option<&str>) -> Node {
    let mut props = vec![
        s(if property.is_some() { "OP" } else { "OO" }),
        i(child),
        i(parent),
    ];
    props.extend(property.map(s));
    n("C", props, vec![])
}
fn field(name: &str, value: Prop) -> Node {
    n(name, vec![value], vec![])
}

fn png(rgba: [u8; 4]) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba(rgba)))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A unit quad in the file's XY plane, normals +Z, two UV sets, one material.
fn quad() -> Node {
    let layer = |name: &str, index: i64, children: Vec<Node>| n(name, vec![i(index)], children);
    object(
        "Geometry",
        10,
        "Quad",
        "Mesh",
        vec![
            field(
                "Vertices",
                Prop::F64s(vec![0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.]),
            ),
            field("PolygonVertexIndex", Prop::I32s(vec![0, 1, 2, -4])),
            layer(
                "LayerElementNormal",
                0,
                vec![
                    field("MappingInformationType", s("ByVertice")),
                    field("ReferenceInformationType", s("Direct")),
                    field("Normals", Prop::F64s([0., 0., 1.].repeat(4))),
                ],
            ),
            layer(
                "LayerElementUV",
                0,
                vec![
                    field("Name", s("map1")),
                    field("MappingInformationType", s("ByPolygonVertex")),
                    field("ReferenceInformationType", s("IndexToDirect")),
                    field("UV", Prop::F64s(vec![0., 0., 1., 0., 1., 1., 0., 1.])),
                    field("UVIndex", Prop::I32s(vec![0, 1, 2, 3])),
                ],
            ),
            layer(
                "LayerElementUV",
                1,
                vec![
                    field("Name", s("lightmap")),
                    field("MappingInformationType", s("ByPolygonVertex")),
                    field("ReferenceInformationType", s("Direct")),
                    field("UV", Prop::F64s(vec![0.5; 8])),
                ],
            ),
            layer(
                "LayerElementMaterial",
                0,
                vec![
                    field("MappingInformationType", s("AllSame")),
                    field("Materials", Prop::I32s(vec![0])),
                ],
            ),
        ],
    )
}

fn scene() -> Vec<Node> {
    vec![
        n("Creator", vec![s("Synthetic test exporter")], vec![]),
        n(
            "GlobalSettings",
            vec![],
            vec![properties(vec![
                ("UpAxis", vec![i(2)]),
                ("UpAxisSign", vec![i(1)]),
                ("FrontAxis", vec![i(1)]),
                ("FrontAxisSign", vec![i(-1)]),
                ("CoordAxis", vec![i(0)]),
                ("CoordAxisSign", vec![i(1)]),
                ("UnitScaleFactor", vec![f(100.)]),
            ])],
        ),
        n(
            "Definitions",
            vec![],
            vec![n(
                "ObjectType",
                vec![s("Material")],
                vec![n(
                    "PropertyTemplate",
                    vec![s("FbxSurfacePhong")],
                    vec![properties(vec![("ShininessExponent", vec![f(20.)])])],
                )],
            )],
        ),
        n(
            "Objects",
            vec![],
            vec![
                quad(),
                object(
                    "Model",
                    20,
                    "Parent",
                    "Null",
                    vec![properties(vec![
                        ("Lcl Translation", vec![f(10.), f(0.), f(0.)]),
                        ("Lcl Rotation", vec![f(0.), f(0.), f(90.)]),
                    ])],
                ),
                object(
                    "Model",
                    21,
                    "Child",
                    "Mesh",
                    vec![properties(vec![(
                        "Lcl Translation",
                        vec![f(0.), f(0.), f(5.)],
                    )])],
                ),
                object(
                    "Model",
                    22,
                    "Hidden",
                    "Mesh",
                    vec![properties(vec![("Visibility", vec![f(0.)])])],
                ),
                object(
                    "Model",
                    23,
                    "Mirrored",
                    "Mesh",
                    vec![properties(vec![
                        ("Lcl Translation", vec![f(-3.), f(0.), f(0.)]),
                        ("Lcl Scaling", vec![f(-1.), f(1.), f(1.)]),
                    ])],
                ),
                object(
                    "Material",
                    30,
                    "Painted",
                    "",
                    vec![properties(vec![
                        ("DiffuseColor", vec![f(0.2), f(0.4), f(0.6)]),
                        ("Opacity", vec![f(0.5)]),
                        ("EmissiveColor", vec![f(1.), f(0.5), f(0.)]),
                        ("EmissiveFactor", vec![f(2.)]),
                    ])],
                ),
                object(
                    "Texture",
                    40,
                    "Paint",
                    "",
                    vec![
                        properties(vec![("UVSet", vec![s("lightmap")])]),
                        field("RelativeFilename", s("textures\\paint.png")),
                        n("ModelUVScaling", vec![f(2.), f(3.)], vec![]),
                    ],
                ),
                object(
                    "Video",
                    50,
                    "Paint",
                    "Clip",
                    vec![field("Content", Prop::Raw(png([200, 100, 50, 255])))],
                ),
                object(
                    "Texture",
                    41,
                    "Spec",
                    "",
                    vec![field("RelativeFilename", s("spec.png"))],
                ),
                object(
                    "Texture",
                    42,
                    "Missing",
                    "",
                    vec![field("RelativeFilename", s("gone.png"))],
                ),
                object("NodeAttribute", 60, "Lamp", "Light", vec![]),
            ],
        ),
        n(
            "Connections",
            vec![],
            vec![
                link(20, 0, None),
                link(21, 20, None),
                link(22, 0, None),
                link(23, 0, None),
                link(10, 21, None),
                link(10, 22, None),
                link(10, 23, None),
                link(30, 21, None),
                link(30, 23, None),
                link(40, 30, Some("DiffuseColor")),
                link(41, 30, Some("SpecularColor")),
                link(42, 30, Some("NormalMap")),
                link(50, 40, None),
                link(60, 20, None),
            ],
        ),
    ]
}

fn close(a: V3, b: V3) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4)
}

#[test]
fn hierarchy_axes_units_materials_and_embedded_textures() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Scene.fbx");
    std::fs::write(&path, write_binary(&scene(), 7400, true)).unwrap();
    let (doc, warnings) = load(&path).unwrap();
    assert_eq!(doc.name, "Scene");
    // Child and mirrored instances of the quad; the hidden one is skipped.
    assert_eq!(doc.triangles.len(), 4);
    assert_eq!(doc.materials.len(), 1);
    // File Z up, meters: the child sits at (10, 0, 5) with the parent's 90° turn.
    // File (1, 0, 0) → Rz(90) (0, 1, 0) + (10, 0, 5) = (10, 1, 5) → Y up (10, 5, -1).
    let child: Vec<V3> = doc.triangles[..2]
        .iter()
        .flat_map(|t| t.positions)
        .collect();
    assert!(child.iter().any(|p| close(*p, [10., 5., -1.])), "{child:?}");
    assert!(child.iter().any(|p| close(*p, [10., 5., 0.])));
    for t in &doc.triangles {
        let geometric = cross(
            sub(t.positions[1], t.positions[0]),
            sub(t.positions[2], t.positions[0]),
        );
        assert!(geometric[1] > 0., "mirroring must keep the face toward +Y");
        assert!(t.normals.iter().all(|n| close(*n, [0., 1., 0.])));
    }
    assert_eq!(doc.triangles[0].uv1.unwrap()[0], [0.5, 0.5]);
    let material = &doc.materials[0];
    assert_eq!(material["name"], "Painted");
    let base = &material["inputs"]["base_color"];
    assert_eq!(base["texture"]["filename"], "paint.png");
    assert_eq!(base["texture"]["texcoord"], 1);
    assert_eq!(base["texture"]["scale"], serde_json::json!([2., 3.]));
    assert_eq!(base["value"], serde_json::json!([1., 1., 1.]));
    assert!((input(material, "geometry_opacity", [1.; 3])[0] - 0.5).abs() < 1e-6);
    assert_eq!(input(material, "emission_color", [0.; 3]), [2., 1., 0.]);
    let rough = input(material, "specular_roughness", [0.; 3])[0];
    assert!(
        (rough - phong_roughness(20.) as f32).abs() < 1e-6,
        "template default applies"
    );
    assert!(material["inputs"]["geometry_normal"].is_null());
    let joined = warnings.join("\n");
    assert!(joined.contains("1 hidden FBX models"), "{joined}");
    assert!(joined.contains("1 light"));
    assert!(joined.contains("textures on SpecularColor"));
    assert!(joined.contains("gone.png"));
    let assets = crate::assets::SceneAssets::new(&doc);
    assert!(assets.warnings.is_empty(), "{:?}", assets.warnings);
}

#[test]
fn ascii_files_read_external_textures_and_concave_polygons() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("Maps")).unwrap();
    std::fs::write(
        temp.path().join("Maps").join("Wood.png"),
        png([128, 128, 255, 255]),
    )
    .unwrap();
    let text = r#"; FBX 7.3.0 project file
FBXHeaderExtension:  {
	FBXVersion: 7300
}
Objects:  {
	Geometry: 1, "Geometry::L", "Mesh" {
		Vertices: *18 {
			a: 0,0,0,2,0,0,2,1,0,1,1,0,1,2,0,0,2,0
		}
		PolygonVertexIndex: *6 {
			a: 0,1,2,3,4,-6
		}
	}
	Model: 2, "Model::L", "Mesh" {
	}
	Material: 3, "Material::Wood", "" {
		ShadingModel: "lambert"
		Properties70:  {
			P: "DiffuseColor", "Color", "", "A",0.5,0.5,0.5
		}
	}
	Texture: 4, "Texture::Wood", "" {
		FileName: "D:\Projects\Old\Maps\WOOD.PNG"
		RelativeFilename: "..\Old\Maps\WOOD.PNG"
	}
}
Connections:  {
	C: "OO",2,0
	C: "OO",1,2
	C: "OO",3,2
	C: "OP",4,3, "NormalMap"
}
"#;
    let path = temp.path().join("Panel.fbx");
    std::fs::write(&path, text).unwrap();
    let (doc, warnings) = load(&path).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(doc.triangles.len(), 4);
    let area: f32 = doc
        .triangles
        .iter()
        .map(|t| {
            let n = cross(
                sub(t.positions[1], t.positions[0]),
                sub(t.positions[2], t.positions[0]),
            );
            dot(n, n).sqrt() * 0.5
        })
        .sum();
    assert!(
        (area - 3e-4).abs() < 1e-7,
        "centimeters by default; L-shape area {area}"
    );
    // Without normals or axis settings, smoothed normals keep facing +Z.
    assert!(
        doc.triangles
            .iter()
            .all(|t| t.normals.iter().all(|n| close(*n, [0., 0., 1.])))
    );
    let normal = &doc.materials[0]["inputs"]["geometry_normal"]["texture"];
    assert_eq!(normal["filename"], "Wood.png");
    assert_eq!(normal["colorSpace"], "linear");
}

#[test]
fn rejects_old_and_damaged_files() {
    let old =
        "; FBX 6.1.0 project file\nObjects:  {\n\tModel: \"Model::Cube\", \"Mesh\" {\n\t}\n}\n";
    let tree = tree::parse(old.as_bytes()).unwrap();
    let result = convert(&tree, "Old".into(), TextureLibrary::new(vec![]));
    assert!(result.err().unwrap().contains("FBX 6"));
    let mut damaged = write_binary(&scene(), 7500, false);
    damaged.truncate(400);
    assert!(tree::parse(&damaged).is_err());
    let mut empty = scene();
    empty[3].children.retain(|node| node.name != "Geometry");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Empty.fbx");
    std::fs::write(&path, write_binary(&empty, 7400, false)).unwrap();
    assert!(load(&path).err().unwrap().contains("no polygon faces"));
}

fn load_nodes(nodes: &[Node]) -> Document {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Animated.fbx");
    std::fs::write(&path, write_binary(nodes, 7400, true)).unwrap();
    load(&path).unwrap().0
}

fn minimal_scene() -> Vec<Node> {
    vec![
        n(
            "GlobalSettings",
            vec![],
            vec![properties(vec![
                ("UnitScaleFactor", vec![f(100.)]),
                ("TimeMode", vec![i(11)]),
            ])],
        ),
        n(
            "Objects",
            vec![],
            vec![
                quad(),
                object("Model", 20, "Panel", "Mesh", vec![]),
                object("Material", 30, "Panel", "", vec![]),
            ],
        ),
        n(
            "Connections",
            vec![],
            vec![link(20, 0, None), link(10, 20, None), link(30, 20, None)],
        ),
    ]
}

fn add_curve(
    nodes: &mut [Node],
    base: i64,
    target: i64,
    property: &str,
    axis: &str,
    values: [f32; 2],
) {
    const SECOND: i64 = 46_186_158_000;
    let objects = &mut nodes
        .iter_mut()
        .find(|n| n.name == "Objects")
        .unwrap()
        .children;
    objects.extend([
        object(
            "AnimationStack",
            base,
            &format!("Take {base}"),
            "",
            vec![properties(vec![
                ("LocalStart", vec![i(0)]),
                ("LocalStop", vec![i(SECOND)]),
                ("ReferenceStart", vec![i(0)]),
                ("ReferenceStop", vec![i(SECOND)]),
            ])],
        ),
        object("AnimationLayer", base + 1, "BaseLayer", "", vec![]),
        object(
            "AnimationCurveNode",
            base + 2,
            "T",
            "",
            vec![properties(vec![
                ("d|X", vec![f(0.)]),
                ("d|Y", vec![f(0.)]),
                ("d|Z", vec![f(0.)]),
            ])],
        ),
        object(
            "AnimationCurve",
            base + 3,
            "X",
            "",
            vec![
                field("Default", f(0.)),
                field("KeyVer", i(4008)),
                field("KeyTime", Prop::I64s(vec![0, SECOND])),
                field("KeyValueFloat", Prop::F32s(values.to_vec())),
                field("KeyAttrFlags", Prop::I32s(vec![4])),
                field("KeyAttrDataFloat", Prop::F32s(vec![0.; 4])),
                field("KeyAttrRefCount", Prop::I32s(vec![2])),
            ],
        ),
    ]);
    let connections = &mut nodes
        .iter_mut()
        .find(|n| n.name == "Connections")
        .unwrap()
        .children;
    connections.extend([
        link(base + 1, base, None),
        link(base + 2, base + 1, None),
        link(base + 2, target, Some(property)),
        link(base + 3, base + 2, Some(axis)),
    ]);
}

pub(crate) fn animated_document() -> Document {
    let mut nodes = minimal_scene();
    add_curve(&mut nodes, 100, 20, "Lcl Translation", "d|X", [0., 2.]);
    add_curve(&mut nodes, 200, 20, "Lcl Translation", "d|X", [0., -4.]);
    load_nodes(&nodes)
}

#[test]
fn animated_takes_preserve_material_edits_placement_append_and_portable_sources() {
    let mut doc = animated_document();
    assert_eq!(doc.animations.len(), 1);
    assert_eq!(doc.animations[0].takes.len(), 2);
    assert!((doc.animations[0].fps - 24.).abs() < 1e-5);
    let base = doc.triangles[0].positions[0];
    doc.materials[0]["name"] = serde_json::json!("Edited surface");
    crate::models::ensure(&mut doc);
    crate::models::set_position(&mut doc, 0, [5., 0., 0.]).unwrap();
    let placed = doc.triangles[0].positions[0];
    doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
    assert!(
        close(doc.triangles[0].positions[0], add(placed, [1., 0., 0.])),
        "{:?}",
        doc.triangles[0].positions
    );
    assert_eq!(doc.materials[0]["name"], "Edited surface");
    doc.evaluate_fbx_frame(0, 1, 24.).unwrap();
    assert!(close(
        doc.triangles[0].positions[0],
        add(placed, [-4., 0., 0.])
    ));
    doc.evaluate_fbx_frame(0, 0, 0.).unwrap();
    assert!(close(doc.triangles[0].positions[0], placed));
    assert!(doc.evaluate_fbx_frame(0, 999, 0.).is_err());
    assert!(doc.evaluate_fbx_frame(0, 0, f64::NAN).is_err());
    let mut destination = Document::sphere();
    let original_triangles = destination.triangles.len();
    destination.append_model(doc).unwrap();
    destination.evaluate_fbx_frame(0, 0, 24.).unwrap();
    assert_eq!(destination.triangles.len(), original_triangles + 2);
    assert!(
        destination.animations[0]
            .slots
            .iter()
            .all(|(_, slot)| *slot >= 1)
    );
    assert!(close(
        destination.triangles[original_triangles].positions[0],
        add(placed, [2., 0., 0.])
    ));
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("Portable.beaver");
    destination.save(&project, &serde_json::json!({})).unwrap();
    let (mut reopened, _) = Document::load(&project).unwrap();
    reopened.evaluate_fbx_frame(0, 1, 12.).unwrap();
    assert!(close(
        reopened.triangles[original_triangles].positions[0],
        add(placed, [-2., 0., 0.])
    ));
    assert_eq!(reopened.materials[1]["name"], "Edited surface");
    assert!(close(base, [0., 0., 0.]));
}

#[test]
fn blend_shape_animation_changes_control_points_before_skinning() {
    let mut nodes = minimal_scene();
    let identity = vec![
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    nodes[1].children.extend([
        object(
            "Geometry",
            50,
            "Raised",
            "Shape",
            vec![
                field("Indexes", Prop::I32s(vec![2])),
                field("Vertices", Prop::F64s(vec![0., 0., 1.])),
                field("Normals", Prop::F64s(vec![0., 0., 0.])),
            ],
        ),
        object("Deformer", 51, "Blend", "BlendShape", vec![]),
        object(
            "Deformer",
            52,
            "Raise",
            "BlendShapeChannel",
            vec![
                field("DeformPercent", f(0.)),
                field("FullWeights", Prop::F64s(vec![100.])),
            ],
        ),
        object(
            "Deformer",
            60,
            "Skin",
            "Skin",
            vec![field("SkinningType", s("Linear"))],
        ),
        object(
            "Deformer",
            61,
            "Cluster",
            "Cluster",
            vec![
                field("Indexes", Prop::I32s(vec![0, 1, 2, 3])),
                field("Weights", Prop::F64s(vec![1.; 4])),
                field("Transform", Prop::F64s(identity.clone())),
                field("TransformLink", Prop::F64s(identity)),
            ],
        ),
        object("Model", 62, "Bone", "LimbNode", vec![]),
    ]);
    nodes[2].children.extend([
        link(50, 52, None),
        link(52, 51, None),
        link(51, 10, None),
        link(61, 60, None),
        link(60, 10, None),
        link(62, 61, None),
        link(62, 0, None),
    ]);
    add_curve(&mut nodes, 100, 52, "DeformPercent", "d|X", [0., 100.]);
    // Bone translation in the same take/layer as the blend channel.
    add_curve(&mut nodes, 200, 62, "Lcl Translation", "d|X", [0., 2.]);
    // Move the bone curve node into the first layer, so one take drives both.
    let connections = &mut nodes[2].children;
    let node = connections
        .iter_mut()
        .find(|c| {
            c.prop(1).and_then(Prop::as_i64) == Some(202)
                && c.prop(2).and_then(Prop::as_i64) == Some(201)
        })
        .unwrap();
    node.props[2] = i(101);
    let mut doc = load_nodes(&nodes);
    doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
    let points: Vec<_> = doc.triangles.iter().flat_map(|t| t.positions).collect();
    assert!(
        points.iter().any(|p| close(*p, [2., 1., 0.5])),
        "{points:?}"
    );
    assert!(points.iter().any(|p| close(*p, [1., 0., 0.])), "{points:?}");
    assert!(
        doc.triangles
            .iter()
            .flat_map(|t| t.normals)
            .all(|n| (dot(n, n) - 1.).abs() < 1e-4)
    );
}

#[test]
fn color_layers_keep_corner_indices_and_linear_values() {
    let mut nodes = minimal_scene();
    nodes[1].children[0].children.push(n(
        "LayerElementColor",
        vec![i(0)],
        vec![
            field("MappingInformationType", s("ByPolygonVertex")),
            field("ReferenceInformationType", s("IndexToDirect")),
            field(
                "Colors",
                Prop::F64s(vec![1., 0., 0., 1., 0., 0.5, 0., 1., 0., 0., 1., 1.]),
            ),
            field("ColorIndex", Prop::I32s(vec![2, 1, 0, 2])),
        ],
    ));
    let doc = load_nodes(&nodes);
    let t = &doc.triangles[0];
    assert!(close(t.paint([1., 0., 0.]), [0., 0., 1.]));
    let green = t.paint([0., 1., 0.]);
    assert!((green[1] - 0.5).abs() < 0.004, "{green:?}");
    assert!(close(t.paint([0., 0., 1.]), [1., 0., 0.]));

    // Blender's default exporter stores sRGB color components. Static and
    // animated imports must choose the same interpretation.
    nodes.push(field("Creator", s("Blender FBX exporter")));
    let blender = load_nodes(&nodes);
    let expected = crate::assets::srgb_to_linear(128. / 255.);
    assert!((blender.triangles[0].paint([0., 1., 0.])[1] - expected).abs() < 1e-5);
    add_curve(&mut nodes, 100, 20, "Lcl Translation", "d|X", [0., 2.]);
    let animated = load_nodes(&nodes);
    let colors: Vec<_> = animated
        .triangles
        .iter()
        .flat_map(|t| t.colors.unwrap())
        .collect();
    assert!(colors.iter().any(|c| *c == pack_color([0., 0.5, 0.])));
    let color_layer = nodes[1].children[0]
        .children
        .iter_mut()
        .find(|n| n.name == "LayerElementColor")
        .unwrap();
    color_layer.children.push(field("ColorSpace", s("linear")));
    let explicit = load_nodes(&nodes);
    let colors: Vec<_> = explicit
        .triangles
        .iter()
        .flat_map(|t| t.colors.unwrap())
        .collect();
    assert!(
        colors
            .iter()
            .any(|c| *c == pack_linear_color([0., 0.5, 0.]))
    );
}

#[test]
fn animated_visibility_can_import_an_empty_initial_frame_and_delete_cleanly() {
    let mut nodes = minimal_scene();
    nodes[1].children[1]
        .children
        .push(properties(vec![("Visibility", vec![f(0.)])]));
    add_curve(&mut nodes, 100, 20, "Visibility", "d|X", [0., 1.]);
    let mut doc = load_nodes(&nodes);
    assert!(doc.triangles.is_empty());
    doc.validate().unwrap();
    crate::models::ensure(&mut doc);
    assert_eq!(crate::models::all(&doc).len(), 1);
    doc.evaluate_fbx_frame(0, 0, 24.).unwrap();
    assert_eq!(doc.triangles.len(), 2);
    assert!(
        doc.materials
            .iter()
            .all(|m| crate::models::read(m).is_some())
    );
    doc.remove_material_geometry(0);
    doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
    assert!(
        doc.triangles.is_empty(),
        "removed surfaces must not respawn with the fallback material"
    );
    doc.remove_material_geometry(0);
    assert!(doc.animations.is_empty());
}

#[test]
fn animated_native_geometry_preserves_hierarchy_axes_mirroring_and_instance_materials() {
    let mut nodes = scene();
    let original = load_nodes(&nodes);
    add_curve(&mut nodes, 100, 20, "Lcl Translation", "d|X", [10., 12.]);
    let mut animated = load_nodes(&nodes);
    assert_eq!(animated.triangles.len(), original.triangles.len());
    let sorted_points = |doc: &Document| {
        let mut points: Vec<_> = doc.triangles.iter().flat_map(|t| t.positions).collect();
        points.sort_by(|a, b| {
            a[0].total_cmp(&b[0])
                .then(a[1].total_cmp(&b[1]))
                .then(a[2].total_cmp(&b[2]))
        });
        points
    };
    // Triangulation diagonals can differ, so compare the set of positions.
    for point in sorted_points(&original) {
        assert!(
            sorted_points(&animated).iter().any(|p| close(*p, point)),
            "{point:?}"
        );
    }
    animated.evaluate_fbx_frame(0, 0, 24.).unwrap();
    for t in &animated.triangles {
        let geometric = cross(
            sub(t.positions[1], t.positions[0]),
            sub(t.positions[2], t.positions[0]),
        );
        assert!(geometric[1] > 0.);
        assert!(t.normals.iter().all(|n| close(*n, [0., 1., 0.])));
    }
}

#[test]
fn imports_authored_normal_strength_height_maps_and_combined_surface_detail() {
    let mut normal_nodes = minimal_scene();
    normal_nodes[1].children[2]
        .children
        .push(properties(vec![("NormalMapFactor", vec![f(0.)])]));
    normal_nodes[1].children.extend([
        object(
            "Texture",
            40,
            "Normal",
            "",
            vec![field("RelativeFilename", s("normal.png"))],
        ),
        object(
            "Video",
            41,
            "Normal",
            "Clip",
            vec![field("Content", Prop::Raw(png([180, 128, 240, 255])))],
        ),
    ]);
    normal_nodes[2]
        .children
        .extend([link(40, 30, Some("NormalMap")), link(41, 40, None)]);
    let flattened = load_nodes(&normal_nodes);
    let assets = crate::assets::SceneAssets::new(&flattened);
    let sample = assets.materials[0].resolve(
        &flattened.materials[0],
        "geometry_normal",
        [1.; 3],
        [0.5; 2],
        [0.; 2],
    );
    assert!(
        (sample[0] - 0.5).abs() < 0.005 && sample[2] > 0.99,
        "{sample:?}"
    );
    assert_eq!(
        flattened.materials[0]["inputs"]["geometry_normal"]["texture"]["sourceStrength"],
        0.
    );
    // Replace the authored strength, then add a grayscale bump map to the same UV set.
    normal_nodes[1].children[2].children.clear();
    normal_nodes[1].children[2].children.push(properties(vec![
        ("NormalMapFactor", vec![f(2.)]),
        ("BumpFactor", vec![f(0.05)]),
    ]));
    let gradient = image::RgbImage::from_fn(16, 8, |x, y| image::Rgb([(x * 10 + y * 4) as u8; 3]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(gradient)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    normal_nodes[1].children.extend([
        object(
            "Texture",
            50,
            "Height",
            "",
            vec![field("RelativeFilename", s("height.png"))],
        ),
        object(
            "Video",
            51,
            "Height",
            "Clip",
            vec![field("Content", Prop::Raw(bytes.into_inner()))],
        ),
    ]);
    normal_nodes[2]
        .children
        .extend([link(50, 30, Some("Bump")), link(51, 50, None)]);
    let combined = load_nodes(&normal_nodes);
    let combined_input = &combined.materials[0]["inputs"]["geometry_normal"];
    assert_eq!(
        combined_input["texture"]["filename"],
        "combined-normal-bump.png"
    );
    assert_eq!(combined_input["texture"]["sourceStrength"], 2.);
    assert!(
        (combined_input["texture"]["sourceBumpStrength"]
            .as_f64()
            .unwrap()
            - 0.05)
            .abs()
            < 1e-6
    );
    let assets = crate::assets::SceneAssets::new(&combined);
    assert!(assets.warnings.is_empty(), "{:?}", assets.warnings);
    let sample = assets.materials[0].resolve(
        &combined.materials[0],
        "geometry_normal",
        [1.; 3],
        [0.5; 2],
        [0.; 2],
    );
    assert!(
        sample[0] > 0.75 && sample[1] > 0.5 && sample[2] > 0.75,
        "{sample:?}"
    );
    // A height-only import uses linear grayscale slopes, rather than decoding
    // grayscale samples as RGB normal vectors.
    normal_nodes[2]
        .children
        .retain(|link| link.prop(1).and_then(Prop::as_i64) != Some(40));
    let height = load_nodes(&normal_nodes);
    let assets = crate::assets::SceneAssets::new(&height);
    let sample = assets.materials[0].resolve(
        &height.materials[0],
        "geometry_normal",
        [1.; 3],
        [0.5; 2],
        [0.; 2],
    );
    assert!(
        sample[0] < 0.5 && sample[1] > 0.5 && sample[2] > 0.99,
        "{sample:?}"
    );
}

#[test]
fn blender_animation_pairs_with_usd_materials_by_name() {
    let mut animated = minimal_scene();
    add_curve(&mut animated, 100, 20, "Lcl Translation", "d|X", [0., 2.]);
    let data = write_binary(&animated, 7400, true);
    // A stand-in for the USD export of the same scene: the rest pose under the
    // same material name, plus a material the animation does not touch.
    let usd = || {
        let mut doc = load_nodes(&minimal_scene());
        doc.materials[0]
            .as_object_mut()
            .unwrap()
            .remove("beaverFbxMaterial");
        let mut ground = doc.triangles[0].clone();
        ground.material = 1;
        doc.materials.push(material("Ground", [0.4; 3], 0., 0.8));
        doc.triangles.push(ground);
        doc
    };
    let mut doc = usd();
    let rest = doc.triangles[0].positions[0];
    let notes = animation::attach_by_material_name(data.clone(), &mut doc, Some(0.)).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(doc.animations.len(), 1);
    assert_eq!(doc.animations[0].slots, vec![(Some(30), 0)]);
    doc.evaluate_fbx_frame(0, 0, 12.).unwrap();
    let panel = doc.triangles.iter().find(|t| t.material == 0).unwrap();
    assert!(close(panel.positions[0], add(rest, [1., 0., 0.])));
    let ground = doc.triangles.iter().find(|t| t.material == 1).unwrap();
    assert_eq!(ground.positions[0], rest, "unpaired materials stay static");

    // Blender's USD writer turns "." into "_"; pairing tolerates either spelling.
    assert_eq!(animation::identifier("Paint.Red 2"), "Paint_Red_2");
    let mut renamed = usd();
    renamed.materials[0]["name"] = serde_json::json!("Other");
    assert!(animation::attach_by_material_name(data.clone(), &mut renamed, None).is_err());
    assert!(renamed.animations.is_empty());

    // Exports that disagree about placement are reported, not silently paired.
    let mut shifted = usd();
    for t in &mut shifted.triangles {
        for p in &mut t.positions {
            p[1] += 50.;
        }
    }
    let notes = animation::attach_by_material_name(data, &mut shifted, Some(0.)).unwrap();
    assert!(notes.iter().any(|n| n.contains("differ")), "{notes:?}");
}
