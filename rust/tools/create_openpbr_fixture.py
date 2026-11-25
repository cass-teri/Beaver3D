"""Small reproducible USD OpenPBR study: image graph, IOR, base weight, emission."""
import math, pathlib
from PIL import Image
from pxr import Gf, Sdf, Usd, UsdGeom, UsdShade
root=pathlib.Path(__file__).resolve().parents[1]/'tests/fixtures/OpenPBRStudy'
root.mkdir(exist_ok=True)
image=Image.new('RGB',(8,8));image.putdata([(220,100,30) if (x//2+y//2)%2 else (35,150,220) for y in range(8) for x in range(8)]);image.save(root/'checker.png')
path=root/'OpenPBRStudy.usda'
if path.exists(): path.unlink()
stage=Usd.Stage.CreateNew(str(path));UsdGeom.SetStageMetersPerUnit(stage,1);UsdGeom.SetStageUpAxis(stage,'Y')
for index,name in enumerate(['GraphPaint','LowIOR','HighIOR','TextureEmission']):
    material=UsdShade.Material.Define(stage,'/Looks/'+name)
    surface=UsdShade.Shader.Define(stage,'/Looks/'+name+'/Surface');surface.CreateIdAttr('ND_open_pbr_surface_surfaceshader');surface.CreateOutput('out',Sdf.ValueTypeNames.Token)
    def scalar(key,value):surface.CreateInput(key,Sdf.ValueTypeNames.Float).Set(value)
    surface.CreateInput('base_color',Sdf.ValueTypeNames.Color3f).Set((0.3,0.12,0.04));scalar('specular_roughness',0.24);scalar('base_weight',0.75);scalar('specular_ior',1.5)
    if index in (0,3):
        material.CreateInput('tint',Sdf.ValueTypeNames.Color3f).Set((0.8,0.7,0.6))
        graph=UsdShade.NodeGraph.Define(stage,'/Looks/'+name+'/Graph')
        image=UsdShade.Shader.Define(stage,str(graph.GetPath())+'/Image');image.CreateIdAttr('ND_image_color3');image.CreateInput('file',Sdf.ValueTypeNames.Asset).Set(Sdf.AssetPath('checker.png'));image.GetInput('file').GetAttr().SetColorSpace('srgb_texture');image.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
        multiply=UsdShade.Shader.Define(stage,str(graph.GetPath())+'/Multiply');multiply.CreateIdAttr('ND_multiply_color3');multiply.CreateInput('in1',Sdf.ValueTypeNames.Color3f).ConnectToSource(image.ConnectableAPI(),'out');multiply.CreateInput('in2',Sdf.ValueTypeNames.Color3f).ConnectToSource(material.ConnectableAPI(),'tint',UsdShade.AttributeType.Input);multiply.CreateOutput('out',Sdf.ValueTypeNames.Color3f)
        graph.CreateOutput('color',Sdf.ValueTypeNames.Color3f).ConnectToSource(multiply.ConnectableAPI(),'out')
        surface.CreateInput('base_color' if index==0 else 'emission_color',Sdf.ValueTypeNames.Color3f).ConnectToSource(graph.ConnectableAPI(),'color')
        if index==3:scalar('emission_luminance',4);scalar('base_weight',0);scalar('specular_weight',0)
    if index==1:scalar('specular_ior',1.0)
    if index==2:scalar('specular_ior',2.5)
    material.CreateSurfaceOutput('mtlx').ConnectToSource(surface.ConnectableAPI(),'out')
    mesh=UsdGeom.Mesh.Define(stage,'/Study/'+name);points=[];normals=[];uv=[];counts=[];indices=[];rings=16;slices=32
    for y in range(rings+1):
        a=y/rings*math.pi
        for x in range(slices+1):
            b=x/slices*math.tau;n=(math.sin(a)*math.cos(b),math.cos(a),math.sin(a)*math.sin(b))
            points.append((n[0]+(index-1.5)*2.4,n[1],n[2]));normals.append(n);uv.append((x/slices,1-y/rings))
    for y in range(rings):
        for x in range(slices):
            a=y*(slices+1)+x;b=a+slices+1
            if y>0:counts.append(3);indices.extend([a,b,a+1])
            if y<rings-1:counts.append(3);indices.extend([a+1,b,b+1])
    mesh.CreatePointsAttr(points);mesh.CreateFaceVertexCountsAttr(counts);mesh.CreateFaceVertexIndicesAttr(indices);mesh.CreateNormalsAttr(normals);mesh.SetNormalsInterpolation('vertex');mesh.CreateSubdivisionSchemeAttr('none');UsdGeom.PrimvarsAPI(mesh).CreatePrimvar('st',Sdf.ValueTypeNames.TexCoord2fArray,'vertex').Set(uv);UsdShade.MaterialBindingAPI.Apply(mesh.GetPrim()).Bind(material)
stage.GetRootLayer().Save()
print(path)
