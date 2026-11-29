"""Integration coverage against the official SDK, including packaged re-evaluation."""
import json, pathlib, struct, tempfile, unittest
from pxr import Gf, Sdf, Usd, UsdGeom, UsdShade
from import_usd import Importer, triangulate

class ImportTests(unittest.TestCase):
    def test_arnold_bottle_layer_replaces_only_bottle_and_keeps_detail(self):
        import shutil
        import numpy as np
        from PIL import Image
        from usd_graph import pixels_full
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            source=Usd.Stage.CreateNew(str(root/'ShdrPlygrnd_OpenPBR.usda'))
            UsdGeom.SetStageMetersPerUnit(source,0.01)
            for name,color in [('bottle',(0,1,0)),('unchanged',(1,0,0))]:
                material=UsdShade.Material.Define(source,'/World/Looks/'+name)
                surface=UsdShade.Shader.Define(source,str(material.GetPath())+'/OriginalSurface')
                surface.CreateIdAttr('ND_open_pbr_surface_surfaceshader')
                surface.CreateInput('base_color',Sdf.ValueTypeNames.Color3f).Set(color)
                surface.GetInput('base_color').GetAttr().SetColorSpace('lin_rec709')
                surface.CreateOutput('out',Sdf.ValueTypeNames.Token)
                material.CreateSurfaceOutput('mtlx').ConnectToSource(surface.ConnectableAPI(),'out')
                mesh=UsdGeom.Mesh.Define(source,'/World/'+name)
                mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)])
                mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2])
                mesh.CreateSubdivisionSchemeAttr('none')
                UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material)
            source.GetRootLayer().Save()
            (root/'textures').mkdir()
            for name,codes in [('Trans',np.full((2,2),224,dtype=np.uint8)),
                               ('CoatOpac',np.full((2,2),47,dtype=np.uint8)),
                               ('Roughness',np.array([[0,64],[128,255]],dtype=np.uint8))]:
                Image.fromarray(codes).save(root/'textures'/f'bottle_MAT_{name}.1001.png')
            Image.new('RGB',(2,2),(128,64,255)).save(root/'textures/bottle_MAT_Normal.1001.png')
            layer=pathlib.Path(__file__).resolve().parents[1]/'presets/OpenPBR-Playground-ArnoldBottle.usda'
            shutil.copy2(layer,root/layer.name)
            output=root/'out';Importer(root/layer.name,output,{}).run()
            header=json.loads((output/'Import.json').read_text())
            self.assertTrue(all(d.startswith('UDIM textures use cached atlases:') for d in header['usd']['diagnostics']),header['usd']['diagnostics'])
            materials={m['name']:m for m in header['materials']}
            self.assertEqual(materials['unchanged']['inputs']['base_color']['value'],[1,0,0])
            inputs=materials['bottle']['inputs']
            self.assertEqual(inputs['base_color']['value'],[1,1,1])
            self.assertEqual(inputs['geometry_thin_walled']['value'],[1,1,1])
            self.assertAlmostEqual(inputs['geometry_opacity']['value'][0],0.62536025)
            self.assertEqual(inputs['coat_ior']['value'],[1.5]*3)
            np.testing.assert_allclose(inputs['transmission_color']['value'],[0.75,1,0.7],atol=1e-6)
            np.testing.assert_allclose(inputs['coat_color']['value'],[0.86624205,1,0.86624205],atol=1e-6)
            def image_value(key):
                value=inputs[key]
                self.assertEqual(value['texture']['colorSpace'],'linear')
                return pixels_full(value['texture']['data'])[...,:3]*np.array(value['value'])
            np.testing.assert_allclose(image_value('transmission_weight'),1.06*224/255,atol=2/65535)
            np.testing.assert_allclose(image_value('coat_weight'),47/255,atol=2/65535)
            roughness=np.array([[0,64],[128,255]])/255
            np.testing.assert_allclose(image_value('specular_roughness')[...,0],0.07+0.93*roughness,atol=2/65535)
            np.testing.assert_allclose(image_value('fuzz_weight')[...,0],roughness**(1/0.7),atol=2/65535)
            normal=image_value('geometry_normal')
            np.testing.assert_allclose(normal,np.broadcast_to([128/255,1-64/255,1],normal.shape),atol=2/65535)
            # The explicit USD graph is portable without usdMtlx recovery.
            self.assertTrue((output/'Source.usdz').is_file())
            packaged=Importer(output/'Source.usdz',root/'roundtrip',{})
            material=UsdShade.Material(packaged.stage.GetPrimAtPath('/World/Looks/bottle'))
            again=packaged.build_material(material);packaged.file.close()
            self.assertEqual(again['inputs'],inputs)

    def test_invisible_authored_cameras_are_available_for_selection(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);stage=Usd.Stage.CreateNew(str(root/'cameras.usda'))
            parent=UsdGeom.Xform.Define(stage,'/Hidden')
            UsdGeom.Imageable(parent).CreateVisibilityAttr(UsdGeom.Tokens.invisible)
            camera=UsdGeom.Camera.Define(stage,'/Hidden/renderCam_main')
            camera.CreateFocalLengthAttr(40);camera.CreateFocusDistanceAttr(169);camera.CreateFStopAttr(8)
            mesh=UsdGeom.Mesh.Define(stage,'/VisibleMesh')
            mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            stage.GetRootLayer().Save();Importer(root/'cameras.usda',root/'out',{}).run()
            cameras=json.loads((root/'out'/'Import.json').read_text())['usd']['cameras']
            self.assertEqual(len(cameras),1);self.assertEqual(cameras[0]['name'],'renderCam_main')
            self.assertFalse(cameras[0]['visible']);self.assertEqual(cameras[0]['fStop'],8)

    def test_openpbr_color_maps_preserve_rgb_and_explicit_acescg_primaries(self):
        from PIL import Image
        import numpy as np
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            stage=Usd.Stage.CreateNew(str(root/'colors.usda'))
            material=UsdShade.Material.Define(stage,'/Material')
            surface=UsdShade.Shader.Define(stage,'/Material/Surface')
            surface.CreateIdAttr('ND_open_pbr_surface_surfaceshader')
            surface.CreateOutput('out',Sdf.ValueTypeNames.Token)
            material.CreateSurfaceOutput('mtlx').ConnectToSource(surface.ConnectableAPI(),'out')
            image=UsdShade.Shader.Define(stage,'/Material/Image')
            image.CreateIdAttr('ND_image_color3');image.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
            image.CreateInput('file',Sdf.ValueTypeNames.Asset).Set(Sdf.AssetPath('color.png'))
            image.GetInput('file').GetAttr().SetColorSpace('ACEScg')
            for key in ('specular_color','coat_color','transmission_color','fuzz_color'):
                surface.CreateInput(key,Sdf.ValueTypeNames.Color3f).ConnectToSource(image.ConnectableAPI(),'out')
            Image.new('RGB',(1,1),(32,128,224)).save(root/'color.png');stage.GetRootLayer().Save()
            importer=Importer(root/'colors.usda',root/'out',{})
            result=importer.build_material(UsdShade.Material(importer.stage.GetPrimAtPath('/Material')))
            importer.file.close()
            for key in ('specular_color','coat_color','transmission_color','fuzz_color'):
                texture=result['inputs'][key]['texture']
                self.assertEqual(texture['channel'],4)
                self.assertEqual(texture['colorSpace'],'linear')
                self.assertFalse(np.allclose(texture['colorMatrix'],np.eye(3)))
                # Neutral white remains neutral through the chromatic adaptation.
                np.testing.assert_allclose(np.array(texture['colorMatrix'])@np.ones(3),np.ones(3),atol=2e-4)

    def test_materialx_color_space_and_length_unit_are_inherited(self):
        from usd_materialx import recover
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            (root/'paint.mtlx').write_text('''<materialx version="1.39" colorspace="lin_rec709">
              <open_pbr_surface name="Surface" type="surfaceshader">
                <input name="base_color" type="color3" value="0.2,0.4,0.6"/>
                <input name="transmission_depth" type="float" value="0.1" unit="meter"/>
              </open_pbr_surface>
              <surfacematerial name="Paint" type="material"><input name="surfaceshader" type="surfaceshader" nodename="Surface"/></surfacematerial>
            </materialx>''')
            stage=Usd.Stage.CreateNew(str(root/'scene.usda'))
            material=UsdShade.Material.Define(stage,'/Paint')
            material.GetPrim().GetReferences().AddReference('paint.mtlx','/MaterialX/Materials/Paint')
            stage.GetRootLayer().Save();importer=Importer(root/'scene.usda',root/'out',{})
            material=UsdShade.Material(importer.stage.GetPrimAtPath('/Paint'));self.assertTrue(recover(importer,material))
            result=importer.build_material(material);importer.file.close()
            for a,b in zip(result['inputs']['base_color']['value'],[0.2,0.4,0.6]):self.assertAlmostEqual(a,b,places=6)
            self.assertEqual(result['inputs']['transmission_depth']['unit'],'meter')

    def test_materialx_reference_applies_usd_opinions_over_usdmtlx_layout(self):
        # Mirrors the OpenPBR Playground: material_assignment.usda overrides
        # referenced MaterialX nodes at <material>/<node>, e.g. stars 50.6 -> 0.5 nits.
        from PIL import Image
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            Image.new('RGB',(1,1),(128,128,128)).save(root/'rough.png')
            (root/'stars.mtlx').write_text('''<materialx version="1.39" colorspace="lin_rec709">
              <image name="Roughness" type="float"><input name="file" type="filename" colorspace="srgb_tx" value="rough.png"/></image>
              <constant name="Weight" type="float"><input name="value" type="float" value="0.25"/></constant>
              <open_pbr_surface name="mtlxopen_pbr_surface" type="surfaceshader">
                <input name="emission_color" type="color3" value="0, 0.57692, 1"/>
                <input name="emission_luminance" type="float" value="50.6451"/>
                <input name="specular_roughness" type="float" nodename="Roughness"/>
                <input name="transmission_weight" type="float" nodename="Weight"/>
              </open_pbr_surface>
              <surfacematerial name="stars" type="material"><input name="surfaceshader" type="surfaceshader" nodename="mtlxopen_pbr_surface"/></surfacematerial>
            </materialx>''')
            stage=Usd.Stage.CreateNew(str(root/'scene.usda'))
            material=UsdShade.Material.Define(stage,'/World/Looks/stars')
            material.GetPrim().GetReferences().AddReference('stars.mtlx','/MaterialX/Materials/stars')
            surface=stage.OverridePrim('/World/Looks/stars/mtlxopen_pbr_surface')
            surface.CreateAttribute('inputs:emission_luminance',Sdf.ValueTypeNames.Float).Set(0.5)
            surface.CreateAttribute('inputs:geometry_thin_walled',Sdf.ValueTypeNames.Bool).Set(True)
            surface.CreateAttribute('inputs:transmission_weight',Sdf.ValueTypeNames.Float).Set(0.9)
            stage.OverridePrim('/World/Looks/stars/Roughness').CreateAttribute('inputs:file',Sdf.ValueTypeNames.Asset).SetColorSpace('raw')
            stage.OverridePrim('/World/Looks/stars/Missing').CreateAttribute('inputs:gain',Sdf.ValueTypeNames.Float).Set(2.0)
            stage.GetRootLayer().Save();importer=Importer(root/'scene.usda',root/'out',{})
            material=UsdShade.Material(importer.stage.GetPrimAtPath('/World/Looks/stars'))
            from usd_materialx import recover
            self.assertTrue(recover(importer,material))
            result=importer.build_material(material);importer.file.close()
            inputs=result['inputs']
            self.assertAlmostEqual(inputs['emission_luminance']['value'][0],0.5,places=6)
            self.assertEqual(inputs['geometry_thin_walled']['value'][0],1.0)
            # The recovered connection keeps precedence over the authored value.
            self.assertAlmostEqual(inputs['transmission_weight']['value'][0],0.25,places=6)
            # The colour-space-only opinion switches the texture to raw decoding.
            self.assertEqual(inputs['specular_roughness']['texture']['colorSpace'],'linear')
            self.assertEqual(importer.recovered_overrides,4)

    def test_concave_polygon(self):
        points=[(0,0,0),(2,0,0),(2,2,0),(1,1,0),(0,2,0)]
        triangles=triangulate(points)
        self.assertEqual(len(triangles),3)
        area=sum(abs((points[b][0]-points[a][0])*(points[c][1]-points[a][1])-(points[b][1]-points[a][1])*(points[c][0]-points[a][0]))/2 for a,b,c in triangles)
        self.assertAlmostEqual(area,3)

    def test_openpbr_materialx_graph_interfaces_channels_and_linear_bake(self):
        import base64, io
        import numpy as np
        from PIL import Image
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);stage=Usd.Stage.CreateNew(str(root/'openpbr.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            mesh=UsdGeom.Mesh.Define(stage,'/Mesh');mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            pv=UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st1',Sdf.ValueTypeNames.TexCoord2fArray,'vertex');pv.Set([(0,0),(1,0),(0,1)])
            material=UsdShade.Material.Define(stage,'/Looks/Coated')
            material.CreateInput('tint',Sdf.ValueTypeNames.Color3f).Set((0.5,0.25,1))
            material.CreateInput('imageFile',Sdf.ValueTypeNames.Asset).Set(Sdf.AssetPath('packed.png'))
            graph=UsdShade.NodeGraph.Define(stage,'/Looks/Coated/Graph')
            image=UsdShade.Shader.Define(stage,'/Looks/Coated/Graph/Image');image.CreateIdAttr('ND_image_color4')
            image.CreateInput('file',Sdf.ValueTypeNames.Asset).ConnectToSource(material.ConnectableAPI(),'imageFile',UsdShade.AttributeType.Input)
            image.GetInput('file').GetAttr().SetColorSpace('srgb_texture')
            uv=UsdShade.Shader.Define(stage,'/Looks/Coated/Graph/UV');uv.CreateIdAttr('ND_texcoord_vector2');uv.CreateInput('index',Sdf.ValueTypeNames.Int).Set(1);uv.CreateOutput('out',Sdf.ValueTypeNames.Float2)
            image.CreateInput('texcoord',Sdf.ValueTypeNames.Float2).ConnectToSource(uv.ConnectableAPI(),'out');image.CreateOutput('out',Sdf.ValueTypeNames.Color4f)
            multiply=UsdShade.Shader.Define(stage,'/Looks/Coated/Graph/Tint');multiply.CreateIdAttr('ND_multiply_color3');multiply.CreateInput('in1',Sdf.ValueTypeNames.Color3f).ConnectToSource(image.ConnectableAPI(),'out');multiply.CreateInput('in2',Sdf.ValueTypeNames.Color3f).ConnectToSource(material.ConnectableAPI(),'tint',UsdShade.AttributeType.Input);multiply.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
            graph.CreateOutput('color',Sdf.ValueTypeNames.Color3f).ConnectToSource(multiply.ConnectableAPI(),'out')
            extract=UsdShade.Shader.Define(stage,'/Looks/Coated/Graph/Alpha');extract.CreateIdAttr('ND_extract_color4');extract.CreateInput('in',Sdf.ValueTypeNames.Color4f).ConnectToSource(image.ConnectableAPI(),'out');extract.CreateInput('index',Sdf.ValueTypeNames.Int).Set(3);extract.CreateOutput('out',Sdf.ValueTypeNames.Float)
            surface=UsdShade.Shader.Define(stage,'/Looks/Coated/Surface');surface.CreateIdAttr('ND_open_pbr_surface_surfaceshader');surface.CreateOutput('out',Sdf.ValueTypeNames.Token)
            surface.CreateInput('base_color',Sdf.ValueTypeNames.Color3f).ConnectToSource(graph.ConnectableAPI(),'color');surface.CreateInput('specular_roughness',Sdf.ValueTypeNames.Float).ConnectToSource(extract.ConnectableAPI(),'out')
            surface.CreateInput('specular_ior',Sdf.ValueTypeNames.Float).Set(2.0);surface.CreateInput('coat_weight',Sdf.ValueTypeNames.Float).Set(0.6)
            material.CreateSurfaceOutput('mtlx').ConnectToSource(surface.ConnectableAPI(),'out')
            preview=UsdShade.Shader.Define(stage,'/Looks/Coated/Preview');preview.CreateIdAttr('UsdPreviewSurface');preview.CreateInput('diffuseColor',Sdf.ValueTypeNames.Color3f).Set((1,0,0));preview.CreateOutput('surface',Sdf.ValueTypeNames.Token);material.CreateSurfaceOutput().ConnectToSource(preview.ConnectableAPI(),'surface')
            UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material)
            Image.new('RGBA',(2,2),(128,64,255,96)).save(root/'packed.png');stage.GetRootLayer().Save()
            output=root/'out';Importer(root/'openpbr.usda',output,{}).run();header=json.loads((output/'Import.json').read_text());self.assertEqual(header['usd']['diagnostics'],[])
            imported=header['materials'][1];self.assertEqual(imported['usdShaderId'],'ND_open_pbr_surface_surfaceshader');self.assertEqual(imported['usdRenderContext'],'mtlx')
            self.assertAlmostEqual(imported['inputs']['coat_weight']['value'][0],0.6,places=5)
            self.assertEqual(imported['inputs']['specular_ior']['value'],[2]*3)
            texture=imported['inputs']['base_color']['texture'];self.assertEqual(texture['texcoord'],0);self.assertEqual(texture['usdPrimvar'],'st1');self.assertEqual(texture['colorSpace'],'linear')
            # Read raw PNG scanline: verify 16-bit precision and linear-light math.
            import zlib
            def first_pixel(texture):
                data=base64.b64decode(texture['data']);offset=8;compressed=b''
                while offset<len(data):
                    size=struct.unpack('>I',data[offset:offset+4])[0];kind=data[offset+4:offset+8]
                    if kind==b'IDAT':compressed+=data[offset+8:offset+8+size]
                    offset+=12+size
                return np.array(struct.unpack('>3H',zlib.decompress(compressed)[1:7]))/65535
            # OpenPBR color math runs in its declared/default ACEScg space, then
            # converts the finished graph into the renderer's linear Rec.709 space.
            from usd_color import convert
            encoded=np.array([128/255,64/255,1],dtype=np.float32)
            expected=convert(convert(encoded,'srgb_texture','ACEScg')*np.array([0.5,0.25,1],dtype=np.float32),'ACEScg')
            multiplier=np.array(imported['inputs']['base_color']['value'])
            np.testing.assert_allclose(first_pixel(texture)*multiplier,np.maximum(expected,0),atol=2/65535)
            # An exact 8-bit channel extraction stays 8-bit (compact, full resolution).
            with Image.open(io.BytesIO(base64.b64decode(imported['inputs']['specular_roughness']['texture']['data']))) as rough:
                self.assertEqual((rough.mode,rough.getpixel((0,0))),('RGB',(96,96,96)))
            # SDK packaging must keep the graph and its image dependency portable.
            again=root/'again';Importer(output/'Source.usdz',again,{}).run();self.assertEqual(json.loads((again/'Import.json').read_text())['usd']['diagnostics'],[])

    def test_bulk_conversion_matches_scalar_for_topology_and_primvars(self):
        import numpy as np
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);stage=Usd.Stage.CreateNew(str(root/'mixed.usda'));UsdGeom.SetStageMetersPerUnit(stage,0.01);UsdGeom.SetStageUpAxis(stage,'Z')
            mesh=UsdGeom.Mesh.Define(stage,'/Mixed');mesh.AddScaleOp().Set((-2,0.5,3));mesh.AddTranslateOp().Set((5,1,2));mesh.CreateOrientationAttr('leftHanded')
            polygons=[[(0,0,0),(1,0,0),(0,1,0)],[(0,0,0),(2,0,0),(2,2,0),(0,2,0)],[(0,0,0),(2,0,0),(0.5,0.5,0),(0,2,0)],[(0,0,0),(2,0,0),(2,2,0),(1,1,0),(0,2,0)],[(0,0,1),(1,0,1),(0,1,1)]]
            points=sum(polygons,[]);counts=list(map(len,polygons));mesh.CreatePointsAttr(points);mesh.CreateFaceVertexCountsAttr(counts);mesh.CreateFaceVertexIndicesAttr(list(range(len(points))));mesh.CreateHoleIndicesAttr([4]);mesh.CreateSubdivisionSchemeAttr('none')
            pv=UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st',Sdf.ValueTypeNames.TexCoord2fArray,'faceVarying');pv.Set([(i/len(points),1-i/len(points)) for i in range(len(points))]);pv.SetIndices(list(reversed(range(len(points)))))
            subset=UsdGeom.Subset.Define(stage,'/Mixed/RedFaces');subset.CreateElementTypeAttr('face');subset.CreateFamilyNameAttr('materialBind');subset.CreateIndicesAttr([1,3]);material=UsdShade.Material.Define(stage,'/Looks/Red');UsdShade.MaterialBindingAPI.Apply(subset.GetPrim()).Bind(material)
            dtype=np.dtype([('values','<f4',(30,)),('material','<u4')])
            for interpolation in ['constant','uniform','vertex','faceVarying','smooth']:
                if interpolation=='smooth':mesh.GetNormalsAttr().Clear();mesh.CreateSubdivisionSchemeAttr('catmullClark')
                else:
                    size=1 if interpolation=='constant' else len(counts) if interpolation=='uniform' else len(points)
                    mesh.CreateNormalsAttr([(0.1,0.2,1)]*size);mesh.SetNormalsInterpolation(interpolation)
                stage.GetRootLayer().Save();fast=root/('fast'+interpolation);slow=root/('slow'+interpolation)
                Importer(root/'mixed.usda',fast,{'subdivisionLevels':0}).run();Importer(root/'mixed.usda',slow,{'scalarMesh':True,'subdivisionLevels':0}).run()
                a=np.frombuffer((fast/'Mesh.bin').read_bytes(),dtype=dtype);b=np.frombuffer((slow/'Mesh.bin').read_bytes(),dtype=dtype)
                self.assertEqual(len(a),8);np.testing.assert_array_equal(a['material'],b['material']);np.testing.assert_allclose(a['values'],b['values'],atol=1e-6)

    def test_singular_mesh_transforms_preserve_faces_and_skip_collapsed_geometry(self):
        import numpy as np
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            for scheme in ('none','catmullClark'):
                for scale in ((2,3,0),(0,0,0)):
                    for scalar in (False,True):
                        with self.subTest(scheme=scheme,scale=scale,scalar=scalar):
                            source=root/f'{scheme}-{scale[0]}-{scalar}.usda';stage=Usd.Stage.CreateNew(str(source))
                            UsdGeom.SetStageMetersPerUnit(stage,1)
                            mesh=UsdGeom.Mesh.Define(stage,'/Mesh');mesh.AddScaleOp().Set(scale)
                            mesh.CreatePointsAttr([(0,0,0),(1,0,0),(1,1,0),(0,1,0)])
                            mesh.CreateFaceVertexCountsAttr([4]);mesh.CreateFaceVertexIndicesAttr([0,1,2,3])
                            mesh.CreateSubdivisionSchemeAttr(scheme)
                            mesh.CreateNormalsAttr([(0,0,1)]*4);mesh.SetNormalsInterpolation('vertex')
                            stage.GetRootLayer().Save()
                            output=root/'out'
                            if scale==(0,0,0):
                                with self.assertRaisesRegex(ValueError,'no renderable polygon meshes'):
                                    Importer(source,output,{'scalarMesh':scalar}).run()
                                self.assertEqual((output/'Mesh.bin').stat().st_size,0)
                                continue
                            Importer(source,output,{'scalarMesh':scalar}).run()
                            records=np.frombuffer((output/'Mesh.bin').read_bytes(),dtype=np.dtype([('values','<f4',(30,)),('material','<u4')]))
                            expected=0 if scale==(0,0,0) else 8 if scheme=='catmullClark' and not scalar else 2
                            self.assertEqual(len(records),expected)
                            self.assertTrue(np.isfinite(records['values']).all())
                            if expected:
                                positions=records['values'][:,:9].reshape(-1,3,3)
                                normals=records['values'][:,9:18].reshape(-1,3,3)
                                geometric=np.cross(positions[:,1]-positions[:,0],positions[:,2]-positions[:,0])
                                geometric/=np.linalg.norm(geometric,axis=1,keepdims=True)
                                np.testing.assert_allclose(normals,np.repeat(geometric[:,None,:],3,axis=1),atol=1e-6)
                            self.assertEqual(json.loads((output/'Import.json').read_text())['triangleCount'],expected)
                            stage=None

    def test_geometry_is_published_before_any_material_images(self):
        source=pathlib.Path(__file__).resolve().parents[1]/'tests/fixtures/OpenPBRStudy/OpenPBRStudy.usda'
        with tempfile.TemporaryDirectory() as tmp:
            output=pathlib.Path(tmp)
            class CheckedImporter(Importer):
                def build_material(inner,material):
                    self.assertTrue((output/'Geometry.json').exists())
                    self.assertFalse((output/'Import.json').exists())
                    self.assertFalse((output/'Source.usdz').exists())
                    header=json.loads((output/'Geometry.json').read_text())
                    self.assertEqual((output/'Mesh.bin').stat().st_size,header['triangleCount']*124)
                    self.assertTrue(all(not m['inputs'] for m in header['materials'][1:]))
                    return super().build_material(material)
            CheckedImporter(source,output,{}).run()
            self.assertTrue((output/'Import.json').exists())

    def test_external_materialx_udim_reference_is_portable(self):
        from PIL import Image
        import base64,io
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);source=root/'source';source.mkdir()
            (source/'paint.mtlx').write_text('''<materialx version="1.39"><image name="albedo" type="color3"><input name="file" type="filename" value="tile.<UDIM>.png" colorspace="Raw"/></image><open_pbr_surface name="surface" type="surfaceshader"><input name="base_color" type="color3" nodename="albedo"/><input name="specular_ior" type="float" value="1.8"/></open_pbr_surface><surfacematerial name="paint" type="material"><input name="surfaceshader" type="surfaceshader" nodename="surface"/></surfacematerial></materialx>''')
            Image.new('RGB',(2,2),(255,0,0)).save(source/'tile.1001.png');Image.new('RGB',(2,2),(0,255,0)).save(source/'tile.1002.png')
            stage=Usd.Stage.CreateNew(str(source/'scene.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            material=UsdShade.Material.Define(stage,'/Looks/Paint');material.GetPrim().GetReferences().AddReference('paint.mtlx','/MaterialX/Materials/paint')
            mesh=UsdGeom.Mesh.Define(stage,'/Mesh');mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none');UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st',Sdf.ValueTypeNames.TexCoord2fArray,'vertex').Set([(0.25,0.25),(1.25,0.25),(0.25,0.75)]);UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material);stage.GetRootLayer().Save()
            output=root/'out';Importer(source/'scene.usda',output,{}).run();header=json.loads((output/'Import.json').read_text());self.assertEqual(header['usd']['recoveredMaterialX'],1)
            self.assertFalse(any('Unresolved' in d or 'No supported' in d or 'Cannot' in d for d in header['usd']['diagnostics']),header['usd']['diagnostics'])
            texture=header['materials'][1]['inputs']['base_color']['texture'];self.assertEqual(texture['scale'],[0.5,1.0])
            with Image.open(io.BytesIO(base64.b64decode(texture['data']))) as atlas:
                self.assertEqual(atlas.getpixel((atlas.width//4,atlas.height//2)),(255,0,0));self.assertEqual(atlas.getpixel((atlas.width*3//4,atlas.height//2)),(0,255,0))
            source.rename(root/'moved-originals')
            again=root/'again';Importer(output/'Source.usdz',again,{}).run();restored=json.loads((again/'Import.json').read_text())
            self.assertFalse(any('Unresolved' in d or 'No supported' in d or 'Cannot' in d for d in restored['usd']['diagnostics']),restored['usd']['diagnostics'])
            self.assertEqual(restored['materials'][1]['inputs'],header['materials'][1]['inputs'])

    def test_udim_atlas_tile_size_option_bounds_and_never_upscales(self):
        from PIL import Image
        import base64,io
        from usd_udim import tile_edge
        self.assertEqual(tile_edge(2048,4096,3,2),2048)   # Playground fabric: 1024 before
        self.assertEqual(tile_edge(4096,4096,4,1),4096)   # chairs at full resolution
        self.assertEqual(tile_edge(2048,512,2,1),512)     # small tiles are not upscaled
        self.assertEqual(tile_edge(4096,4096,10,1),1638)  # atlas edge limit
        self.assertEqual(tile_edge(4096,4096,8,8),1448)   # decode allocation limit
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            (root/'paint.mtlx').write_text('''<materialx version="1.39"><image name="albedo" type="color3"><input name="file" type="filename" value="tile.<UDIM>.png" colorspace="srgb_tx"/></image><open_pbr_surface name="surface" type="surfaceshader"><input name="base_color" type="color3" nodename="albedo"/></open_pbr_surface><surfacematerial name="paint" type="material"><input name="surfaceshader" type="surfaceshader" nodename="surface"/></surfacematerial></materialx>''')
            for tile,color in ((1001,(255,0,0)),(1002,(0,255,0))):Image.new('RGB',(16,16),color).save(root/f'tile.{tile}.png')
            stage=Usd.Stage.CreateNew(str(root/'scene.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            material=UsdShade.Material.Define(stage,'/Looks/Paint');material.GetPrim().GetReferences().AddReference('paint.mtlx','/MaterialX/Materials/paint')
            mesh=UsdGeom.Mesh.Define(stage,'/Mesh');mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st',Sdf.ValueTypeNames.TexCoord2fArray,'vertex').Set([(0.25,0.25),(1.25,0.25),(0.25,0.75)]);UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material);stage.GetRootLayer().Save()
            for options,size in (({},(32,16)),({'udimTileSize':8},(16,8))):
                output=root/('out'+str(size[0]));Importer(root/'scene.usda',output,options).run()
                texture=json.loads((output/'Import.json').read_text())['materials'][1]['inputs']['base_color']['texture']
                with Image.open(io.BytesIO(base64.b64decode(texture['data']))) as atlas:self.assertEqual(atlas.size,size)

    def test_graph_16bit_hdr_and_cache_invalidation(self):
        import base64
        import numpy as np
        from usd_graph import Evaluator,png16,pixels_full
        with tempfile.TemporaryDirectory() as tmp:
            path=pathlib.Path(tmp)/'source.png';stage=Usd.Stage.CreateInMemory()
            image=UsdShade.Shader.Define(stage,'/Image');image.CreateIdAttr('ND_image_color3');image.CreateInput('file',Sdf.ValueTypeNames.Asset).Set(Sdf.AssetPath(str(path)));image.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
            multiply=UsdShade.Shader.Define(stage,'/Gain');multiply.CreateIdAttr('ND_multiply_color3');multiply.CreateInput('in1',Sdf.ValueTypeNames.Color3f).ConnectToSource(image.ConnectableAPI(),'out');multiply.CreateInput('in2',Sdf.ValueTypeNames.Color3f).Set((4,4,4));multiply.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
            surface=UsdShade.Shader.Define(stage,'/Surface');inp=surface.CreateInput('emission_color',Sdf.ValueTypeNames.Color3f);inp.ConnectToSource(multiply.ConnectableAPI(),'out')
            class Stub:
                time=Usd.TimeCode.Default()
                def texture(inner,shader,output,parameter,seen):return {'data':base64.b64encode(path.read_bytes()).decode(),'filename':'source.png','channel':4,'colorSpace':'linear','scale':[1,1],'offset':[0,0],'texcoord':0,'usdPrimvar':'st'},[1,1,1]
            original=np.array([[[0.123456,0.5,0.9]]],dtype=np.float32);path.write_bytes(png16(original))
            first=Evaluator(Stub(),'emission_color').resolve(inp)
            decoded=pixels_full(first['texture']['data'])[...,:3]*first['value']
            np.testing.assert_allclose(decoded,original*4,atol=8/65535)
            second=Evaluator(Stub(),'emission_color').resolve(inp);self.assertEqual(second,first)
            path.write_bytes(png16(np.array([[[0.8,0.2,0.1]]],dtype=np.float32)))
            changed=Evaluator(Stub(),'emission_color').resolve(inp);self.assertNotEqual(changed,first)

    def test_point_instancer_mask_and_transform(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);stage=Usd.Stage.CreateNew(str(root/'points.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            inst=UsdGeom.PointInstancer.Define(stage,'/Copies')
            mesh=UsdGeom.Mesh.Define(stage,'/Copies/Prototype')
            mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            inst.CreatePrototypesRel().SetTargets([mesh.GetPath()]);inst.CreateProtoIndicesAttr([0,0]);inst.CreatePositionsAttr([(3,0,0),(8,0,0)]);inst.CreateIdsAttr([10,20]);inst.CreateInvisibleIdsAttr([20]);stage.GetRootLayer().Save()
            output=root/'out';Importer(root/'points.usda',output,{}).run()
            self.assertEqual(json.loads((output/'Import.json').read_text())['triangleCount'],1)
            self.assertAlmostEqual(struct.unpack('<30fI',(output/'Mesh.bin').read_bytes())[0],3)

    def test_composition_instances_time_variants_and_package(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            asset=Usd.Stage.CreateNew(str(root/'asset.usda'))
            asset_root=UsdGeom.Xform.Define(asset,'/Asset')
            mesh=UsdGeom.Mesh.Define(asset,'/Asset/Shape')
            mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)])
            mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            asset.SetDefaultPrim(asset_root.GetPrim());asset.GetRootLayer().Save()
            stage=Usd.Stage.CreateNew(str(root/'scene.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            first=UsdGeom.Xform.Define(stage,'/First');first.GetPrim().GetReferences().AddReference('asset.usda');first.GetPrim().SetInstanceable(True)
            move=first.AddTranslateOp();move.Set(Gf.Vec3d(0,0,0),1);move.Set(Gf.Vec3d(2,0,0),2)
            second=UsdGeom.Xform.Define(stage,'/Second');second.GetPrim().GetReferences().AddReference('asset.usda');second.GetPrim().SetInstanceable(True);second.AddTranslateOp().Set(Gf.Vec3d(4,0,0))
            variants=second.GetPrim().GetVariantSets().AddVariantSet('look')
            for name in ('shown','hidden'):
                variants.AddVariant(name);variants.SetVariantSelection(name)
                with variants.GetVariantEditContext(): UsdGeom.Imageable(second).CreateVisibilityAttr().Set('invisible' if name=='hidden' else 'inherited')
            variants.SetVariantSelection('shown');stage.SetStartTimeCode(1);stage.SetEndTimeCode(2);stage.GetRootLayer().Save()
            output=root/'out';Importer(root/'scene.usda',output,{'time':2}).run()
            header=json.loads((output/'Import.json').read_text());self.assertEqual(header['triangleCount'],2)
            positions=struct.unpack('<30fI',(output/'Mesh.bin').read_bytes()[:124]);self.assertAlmostEqual(positions[0],2)
            repack=root/'again';Importer(output/'Source.usdz',repack,{'time':1,'variants':[{'prim':'/Second','set':'look','value':'hidden'}]}).run()
            self.assertEqual(json.loads((repack/'Import.json').read_text())['triangleCount'],1)
            self.assertAlmostEqual(struct.unpack('<30fI',(repack/'Mesh.bin').read_bytes()[:124])[0],0)

    def test_renderer_subdivision_limit_caps_import_and_packaged_reload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            source = root / 'quad.usda'
            stage = Usd.Stage.CreateNew(str(source))
            mesh = UsdGeom.Mesh.Define(stage, '/Quad')
            mesh.CreatePointsAttr([(0,0,0),(1,0,0),(1,1,0),(0,1,0)])
            mesh.CreateFaceVertexCountsAttr([4])
            mesh.CreateFaceVertexIndicesAttr([0,1,2,3])
            mesh.CreateSubdivisionSchemeAttr('catmullClark')
            mesh.CreateInterpolateBoundaryAttr('edgeAndCorner')
            stage.GetRootLayer().Save()

            for limit, triangle_count in [(0, 2), (1, 8), (3, 32)]:
                output = root / f'level-{limit}'
                Importer(source, output, {
                    'subdivisionLevels': 2, 'maxSubdivisionLevel': limit,
                }).run()
                header = json.loads((output / 'Import.json').read_text())
                self.assertEqual(header['triangleCount'], triangle_count)
                self.assertEqual(header['usd']['subdivisionLevels'], min(2, limit))
                self.assertEqual(header['usd']['requestedSubdivisionLevels'], 2)
                source = output / 'Source.usdz'

    def test_adaptive_lod_bias_uses_world_edge_size_and_caps(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            source = root / 'lod.usda'
            stage = Usd.Stage.CreateNew(str(source))
            UsdGeom.SetStageMetersPerUnit(stage, 0.01)
            for name, scale in [('Small', 8), ('Large', 32)]:
                mesh = UsdGeom.Mesh.Define(stage, '/' + name)
                mesh.CreatePointsAttr([(0,0,0),(1,0,0),(1,1,0),(0,1,0)])
                mesh.CreateFaceVertexCountsAttr([4])
                mesh.CreateFaceVertexIndicesAttr([0,1,2,3])
                mesh.CreateSubdivisionSchemeAttr('catmullClark')
                mesh.CreateInterpolateBoundaryAttr('edgeAndCorner')
                mesh.AddScaleOp().Set(Gf.Vec3f(scale))
            stage.GetRootLayer().Save()

            cases = [
                (None, 3, 3, 128 + 128),
                (0, 3, 3, 2 + 32),
                (1, 3, 3, 8 + 128),
                (-1, 3, 3, 2 + 8),
                (1, 3, 1, 8 + 8),
                (1, 1, 3, 8 + 8),
            ]
            for i, (bias, requested, limit, triangles) in enumerate(cases):
                with self.subTest(bias=bias, requested=requested, limit=limit):
                    output = root / f'lod-{i}'
                    Importer(source, output, {
                        'adaptiveLodBias': bias, 'subdivisionLevels': requested,
                        'maxSubdivisionLevel': limit,
                    }).run()
                    header = json.loads((output / 'Import.json').read_text())
                    self.assertEqual(header['triangleCount'], triangles)
                    self.assertEqual(header['usd']['adaptiveLodBias'], bias)
                    source = output / 'Source.usdz'

    def test_subdivision_cube_rules_and_face_varying_seams(self):
        import numpy as np
        from usd_subdivision import refine
        points=np.array([[-1,-1,-1],[1,-1,-1],[1,1,-1],[-1,1,-1],[-1,-1,1],[1,-1,1],[1,1,1],[-1,1,1]],dtype=float)
        faces=np.array([[0,3,2,1],[4,5,6,7],[0,1,5,4],[3,7,6,2],[0,4,7,3],[1,2,6,5]])
        uv=[np.repeat(np.column_stack((np.arange(6),np.zeros(6))),4,axis=0)]
        p,f,u,m=refine(points,faces,uv,np.arange(6))
        self.assertEqual(len(p),26);self.assertEqual(len(f),24)
        np.testing.assert_allclose(p[6],[5/9]*3)
        np.testing.assert_array_equal(m,np.repeat(np.arange(6),4))
        np.testing.assert_array_equal(u[0][:,0],np.repeat(np.arange(6),16))

    def test_subdivision_smooths_face_varying_uvs_per_linear_interpolation_rule(self):
        # Substance-painted Playground chairs only line up with smoothed UVs; linear
        # per-face UVs sampled the texture padding at slat ends and post tops.
        import numpy as np
        xs=[0.,1.,3.,4.];ys=[0.,2.,3.,5.]
        points=[(x,y,0.) for y in ys for x in xs]
        faces=[[j*4+i,j*4+i+1,(j+1)*4+i+1,(j+1)*4+i] for j in range(3) for i in range(3)]
        dtype=np.dtype([('values','<f4',(30,)),('material','<u4')])
        def run(rule,tmp):
            root=pathlib.Path(tmp)/rule;root.mkdir()
            stage=Usd.Stage.CreateNew(str(root/'grid.usda'));UsdGeom.SetStageMetersPerUnit(stage,1)
            mesh=UsdGeom.Mesh.Define(stage,'/Grid');mesh.CreatePointsAttr(points)
            mesh.CreateFaceVertexCountsAttr([4]*len(faces));mesh.CreateFaceVertexIndicesAttr([i for f in faces for i in f])
            mesh.CreateSubdivisionSchemeAttr('catmullClark');mesh.CreateFaceVaryingLinearInterpolationAttr(rule)
            # One UV island whose layout equals the cage, indexed like the vertices.
            st=UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st',Sdf.ValueTypeNames.TexCoord2fArray,UsdGeom.Tokens.faceVarying)
            st.Set([(x/4,y/5) for x,y,_ in points]);st.SetIndices([i for f in faces for i in f])
            stage.GetRootLayer().Save()
            Importer(root/'grid.usda',root/'out',{'subdivisionLevels':2}).run()
            records=np.frombuffer((root/'out'/'Mesh.bin').read_bytes(),dtype=dtype)
            position=records['values'][:,:9].reshape(-1,3)[:,:2];uv=records['values'][:,18:24].reshape(-1,2)
            return position,uv*[4,5]
        with tempfile.TemporaryDirectory() as tmp:
            position,uv=run('cornersPlus1',tmp)
            # A smooth UV island that matches the cage follows the smoothed surface exactly.
            np.testing.assert_allclose(uv,position,atol=1e-4)
            position,uv=run('all',tmp)
            # Linear interpolation keeps the cage layout, which departs from the surface.
            self.assertGreater(np.abs(uv-position).max(),0.05)

    def test_finite_light_geometry_normalization_and_import_settings(self):
        from pxr import UsdLux
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);stage=Usd.Stage.CreateNew(str(root/'light.usda'));UsdGeom.SetStageMetersPerUnit(stage,0.01)
            mesh=UsdGeom.Mesh.Define(stage,'/Mesh');mesh.CreatePointsAttr([(0,0,0),(1,0,0),(0,1,0)]);mesh.CreateFaceVertexCountsAttr([3]);mesh.CreateFaceVertexIndicesAttr([0,1,2]);mesh.CreateSubdivisionSchemeAttr('none')
            light=UsdLux.RectLight.Define(stage,'/Key');light.CreateWidthAttr(2);light.CreateHeightAttr(2);light.CreateIntensityAttr(100);light.CreateExposureAttr(1);light.CreateNormalizeAttr(True);light.CreateColorAttr((1,0.5,0.25))
            stage.GetRootLayer().Save();Importer(root/'light.usda',root/'out',{}).run()
            data=json.loads((root/'out'/'Import.json').read_text())
            self.assertEqual(data['triangleCount'],3)
            emitter=[m for m in data['materials'] if m.get('beaverAnalyticLight')][0]
            self.assertEqual(emitter['inputs']['emission_color']['value'],[50,25,12.5])
            self.assertEqual(data['settings']['keyIntensity'],0)
            self.assertEqual(data['settings']['pathTraceBounces'],12)
            self.assertAlmostEqual(data['settings']['outputAspectRatio'],16/9)
            self.assertEqual(data['settings']['rustPreviewSamples'],128)

if __name__=='__main__': unittest.main()
