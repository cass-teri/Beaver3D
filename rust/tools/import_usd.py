"""OpenUSD stage-to-render snapshot bridge. Original composed sources are retained
in Source.usdz. This process never writes to an incoming USD layer.
"""
import argparse, base64, io, json, math, os, pathlib, shutil, struct, sys, time, traceback
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
from pxr import Ar, Gf, Sdf, Usd, UsdGeom, UsdShade, UsdSkel, UsdUtils
from usd_color import COLORS, convert as convert_color, texture_transform

OPENPBR = set('base_weight base_color base_diffuse_roughness base_metalness subsurface_weight subsurface_color subsurface_radius subsurface_radius_scale subsurface_scatter_anisotropy specular_weight specular_color specular_roughness specular_roughness_anisotropy specular_ior transmission_weight transmission_color transmission_depth transmission_scatter transmission_scatter_anisotropy transmission_dispersion_scale transmission_dispersion_abbe_number coat_weight coat_color coat_roughness coat_roughness_anisotropy coat_ior coat_darkening fuzz_weight fuzz_color fuzz_roughness thin_film_weight thin_film_thickness thin_film_ior emission_luminance emission_color geometry_opacity geometry_thin_walled geometry_normal geometry_tangent geometry_coat_normal geometry_coat_tangent'.split())
PREVIEW = {'diffuseColor':'base_color', 'metallic':'base_metalness', 'roughness':'specular_roughness', 'ior':'specular_ior', 'opacity':'geometry_opacity', 'normal':'geometry_normal', 'emissiveColor':'emission_color', 'specularColor':'specular_color'}

def vector(v, default=None):
    if v is None: return default
    if isinstance(v, (int, float, bool)): return [float(v)]*3
    try:
        values=list(v)
        if len(values)>=3: return [float(x) for x in values[:3]]
    except (TypeError, ValueError): pass
    return default

def unit(v):
    length=math.sqrt(sum(x*x for x in v))
    return [x/max(length,1e-20) for x in v]

def cross(a,b): return [a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]
def sub(a,b): return [a[i]-b[i] for i in range(3)]
def dot(a,b): return sum(a[i]*b[i] for i in range(3))
def authored_value(inp,time,seen=None):
    if not inp: return None
    seen=set() if seen is None else seen
    path=str(inp.GetAttr().GetPath())
    if path in seen: raise ValueError('Cyclic interface input at '+path)
    source=inp.GetConnectedSource()
    if source:
        api,name,kind=source
        return authored_value(api.GetInput(name) if kind==UsdShade.AttributeType.Input else api.GetOutput(name),time,seen|{path})
    return inp.Get(time)

def matrix(m): return [float(m[r][c]) for r in range(4) for c in range(4)]

from usd_geometry_utils import triangulate
from usd_subdivision import subdivision_levels

def linked_material(material,value):
    """Painter imports name each surface after its Texture Set and keep the
    project link Beaver uses to send the mesh back (see painter_usd.py)."""
    prim=material.GetPrim()
    texture_set=prim.GetCustomDataByKey('beaver:painterTextureSet')
    if texture_set:value['name']=str(texture_set);value['beaverPainterTextureSet']=str(texture_set)
    source=prim.GetCustomDataByKey('beaver:painterSource')
    if source:value['beaverPainterSource']=str(source)
    context=prim.GetCustomDataByKey('beaver:painterContext')
    if context:
        context=json.loads(str(context))
        if context.get('version')!=1:raise ValueError('Unsupported Painter authoring context version')
        value['beaverPainterContext']=context
    return value

class Importer:
    def __init__(self, source, output, options):
        self.started=time.perf_counter();self.timings={}
        self.source=str(pathlib.Path(source).resolve());self.output=pathlib.Path(output);self.output.mkdir(parents=True,exist_ok=True);self.options=options
        self.stage=Usd.Stage.Open(self.source,Usd.Stage.LoadAll)
        if not self.stage: raise ValueError('OpenUSD could not open the stage')
        self.timings["stageOpenMs"]=(time.perf_counter()-self.started)*1000
        self.stage.SetEditTarget(self.stage.GetSessionLayer())
        self.diagnostics=[];self.diagnostic_set=set();self.materials=[];self.material_ids={};self.texture_uv_names=[];self.texture_cache={};self.prims=[];self.triangle_count=0;self.cameras=[];self.lights=[];self.environment=None
        self.time_value=float(options.get('time',self.stage.GetStartTimeCode() if self.stage.HasAuthoredTimeCodeRange() else 0))
        self.time=Usd.TimeCode(self.time_value)
        self.up=str(UsdGeom.GetStageUpAxis(self.stage));self.meters=float(UsdGeom.GetStageMetersPerUnit(self.stage))
        for variant in options.get('variants',[]):
            prim=self.stage.GetPrimAtPath(variant['prim']);vs=prim.GetVariantSet(variant['set']) if prim else None
            if not vs or variant['value'] not in vs.GetVariantNames(): raise ValueError('Invalid variant selection: '+str(variant))
            vs.SetVariantSelection(variant['value'])
        self.xforms=UsdGeom.XformCache(self.time)
        self.default_material=self.add_material({'version':'1.1.2','name':'USD default surface','inputs':{'base_color':{'value':[0.5]*3},'specular_roughness':{'value':[0.5]*3}}},'__default')
        self.materialx_layer=Sdf.Layer.CreateAnonymous("RecoveredMaterialX.usda");self.recovered_materials=0;self.recovered_overrides=0
        self.defer_materials=True;self.pending_materials=[];self.pending_domes=[]
        self.file=open(self.output/'Mesh.bin','wb',buffering=1024*1024)

    def warn(self, message):
        if message not in self.diagnostic_set:
            self.diagnostic_set.add(message);self.diagnostics.append(message)

    def progress(self, message):
        temporary = self.output / 'progress.next'
        payload = json.dumps({'message': message})
        for attempt in range(5):
            try:
                temporary.write_text(payload)
                os.replace(temporary, self.output / 'Progress.json')
                return
            except OSError as error:
                if os.name != 'nt' or getattr(error, 'winerror', None) not in (5, 32, 33):
                    raise
                # Windows can briefly lock either file during a progress update.
                # Keep the previous complete message if publishing stays blocked;
                # a status notification must not abort the USD import.
                if attempt == 4:
                    return
                time.sleep(0.01)

    def convert(self, point, direction=False):
        p=[float(point[0]),float(point[1]),float(point[2])]
        if self.up=='Z': p=[p[0],p[2],-p[1]]
        return p if direction else [v*self.meters for v in p]

    def add_material(self, value, path):
        index=len(self.materials);self.materials.append(value);self.material_ids[path]=index;return index

    def asset_bytes(self, value, attribute=None):
        path=value.path if isinstance(value,Sdf.AssetPath) else str(value)
        resolved=value.resolvedPath if isinstance(value,Sdf.AssetPath) else ''
        if not resolved and attribute:
            stack=attribute.GetPropertyStack(self.time)
            if stack: path=Sdf.ComputeAssetPathRelativeToLayer(stack[0].layer,path)
        resolved=resolved or str(Ar.GetResolver().Resolve(path))
        if not resolved: raise ValueError('Unresolved asset: '+path)
        asset=Ar.GetResolver().OpenAsset(Ar.ResolvedPath(resolved))
        if not asset: raise ValueError('Cannot read asset: '+resolved)
        return bytes(asset.GetBuffer()), pathlib.Path(path).name, resolved

    def uv_binding(self, shader, visited=None):
        visited=set() if visited is None else visited
        path=str(shader.GetPath())
        if path in visited: raise ValueError('Cyclic texture coordinate graph')
        visited.add(path);sid=str(shader.GetIdAttr().Get() or '')
        if sid.startswith('ND_texcoord_'):
            index=int(authored_value(shader.GetInput('index'),self.time) or 0)
            if index not in (0,1): raise ValueError('Texture coordinate index exceeds renderer UV slots')
            return ('st' if index==0 else 'st1'),[1.,1.],[0.,0.]
        if 'PrimvarReader' in sid or 'geompropvalue' in sid:
            name=authored_value(shader.GetInput('varname'),self.time) or authored_value(shader.GetInput('geomprop'),self.time) or 'st'
            return str(name),[1.,1.],[0.,0.]
        if sid=='UsdTransform2d' or 'transform2d' in sid:
            rotation=shader.GetInput('rotation').Get(self.time) or 0
            if abs(float(rotation))>1e-6: raise ValueError('Rotated UV texture coordinates are not yet evaluated')
            scale=shader.GetInput('scale').Get(self.time) or Gf.Vec2f(1);offset=shader.GetInput('translation').Get(self.time) or Gf.Vec2f(0)
            source=shader.GetInput('in').GetConnectedSource()
            name,s,o=self.uv_binding(UsdShade.Shader(source[0].GetPrim()),visited) if source else ('st',[1.,1.],[0.,0.])
            return name,[s[i]*float(scale[i]) for i in range(2)],[o[i]*float(scale[i])+float(offset[i]) for i in range(2)]
        raise ValueError('Unsupported UV node '+sid)

    def texture(self, shader, output_name, parameter, seen):
        sid=str(shader.GetIdAttr().Get() or '')
        if 'normalmap' in sid.lower():
            source=shader.GetInput('in').GetConnectedSource()
            if not source: raise ValueError('Unconnected normal map')
            return self.texture(UsdShade.Shader(source[0].GetPrim()),str(source[1]),parameter,seen)
        if sid not in ('UsdUVTexture','ND_image_color3','ND_image_color4','ND_image_float','ND_image_vector3','ND_tiledimage_color3','ND_tiledimage_float'):
            raise ValueError('Unsupported shading node '+sid+' at '+str(shader.GetPath()))
        file_input=shader.GetInput('file');value=authored_value(file_input,self.time)
        if not value: raise ValueError('Texture has no file at '+str(shader.GetPath()))
        if '<UDIM>' in value.path:
            from usd_udim import atlas
            value=atlas(self,shader,file_input,parameter)
        name='st';scale=[1.,1.];offset=[0.,0.]
        st=shader.GetInput('st') or shader.GetInput('texcoord');source=st.GetConnectedSource() if st else None
        if source: name,scale,offset=self.uv_binding(UsdShade.Shader(source[0].GetPrim()))
        if name not in self.texture_uv_names: self.texture_uv_names.append(name)
        color_parameter=parameter in COLORS
        default_space='sRGB' if color_parameter and pathlib.Path(value.path).suffix.lower() not in ('.exr','.hdr') else 'raw'
        color_space=shader.GetInput('sourceColorSpace').Get(self.time)
        if not color_space:
            color_space=file_input.GetAttr().GetColorSpace() or default_space
        if str(color_space).lower() in ('auto',''): color_space=default_space
        encoding,matrix=texture_transform(str(color_space))
        data,filename,resolved=self.asset_bytes(value,file_input.GetAttr())
        rgb_parameter=color_parameter or parameter in ('geometry_normal','geometry_coat_normal','geometry_tangent','geometry_coat_tangent')
        channel={'r':0,'g':1,'b':2,'a':3,'x':0,'y':1,'z':2}.get(output_name,4 if rgb_parameter else 0)
        key=(resolved,str(color_space))
        encoded=self.texture_cache.get(key)
        if encoded is None: encoded=base64.b64encode(data).decode('ascii');self.texture_cache[key]=encoded
        pixel_scale=shader.GetInput('scale').Get(self.time) or Gf.Vec4f(1);bias=shader.GetInput('bias').Get(self.time) or Gf.Vec4f(0)
        normal_decode=parameter=='geometry_normal' and all(abs(float(pixel_scale[i])-2)<1e-5 and abs(float(bias[i])+1)<1e-5 for i in range(3))
        if not normal_decode and any(abs(float(bias[i]))>1e-8 for i in range(3)): raise ValueError('Texture bias requires graph evaluation at '+str(shader.GetPath()))
        multiplier=[1.,1.,1.] if normal_decode else [float(pixel_scale[i if channel==4 else channel]) for i in range(3)]
        binding={'data':encoded,'filename':filename,'channel':channel,'colorSpace':encoding,'sourceColorSpace':str(color_space),'scale':scale,'offset':offset,'texcoord':0,'usdPrimvar':name}
        if matrix is not None:binding['colorMatrix']=matrix
        return binding,multiplier

    def resolve_input(self, inp, parameter, seen=None):
        seen=set() if seen is None else seen
        if not inp: return None
        path=str(inp.GetAttr().GetPath())
        if path in seen: raise ValueError('Cyclic shading connection at '+path)
        seen.add(path);source=inp.GetConnectedSource()
        if source:
            api,name,kind=source
            if kind==UsdShade.AttributeType.Input: return self.resolve_input(api.GetInput(name),parameter,seen)
            shader=UsdShade.Shader(api.GetPrim())
            if not shader:
                output=api.GetOutput(name)
                return self.resolve_input(output,parameter,seen)
            try:
                if 'normalmap' in str(shader.GetIdAttr().Get() or '').lower() and shader.GetInput('scale').Get(self.time) not in (None,1.0): raise ValueError('Normal map scale requires baking')
                texture,multiplier=self.texture(shader,str(name),parameter,seen)
            except ValueError:
                from usd_graph import Evaluator
                return Evaluator(self,parameter).resolve(inp)
            return {'value':multiplier,'texture':texture}
        value=vector(inp.Get(self.time))
        if value is None:return None
        result={'value':value}
        if parameter in COLORS:
            space=inp.GetAttr().GetColorSpace() or getattr(self,'material_color_space','lin_rec709')
            result['value']=convert_color(value,space).tolist()
            result['sourceColorSpace']=space
        unit=inp.GetAttr().GetCustomDataByKey('beaver:unit')
        if unit:result['unit']=unit
        return result

    def material(self, material):
        if not material: return self.default_material
        path=str(material.GetPath())
        if path in self.material_ids: return self.material_ids[path]
        if self.defer_materials:
            if not any(material.ComputeSurfaceSource(context)[0] for context in ('mtlx','')):
                try:
                    from usd_materialx import recover
                    if recover(self,material):self.recovered_materials+=1
                except Exception as error:self.warn('MaterialX '+path+': '+str(error))
            # Discover only UV placement now; do not read/bake/decode images.
            for context in ('mtlx','','universalRenderContext'):
                computed=material.ComputeSurfaceSource(context)
                if computed and computed[0]:
                    self.discover_uvs(computed[0]);break
            index=self.add_material(linked_material(material,{'version':'1.1.2','name':str(material.GetPrim().GetName()),'inputs':{},'usdPath':path}),path)
            self.pending_materials.append((index,material));return index
        return self.add_material(self.build_material(material),path)

    def discover_uvs(self,shader,seen=None):
        seen=set() if seen is None else seen
        path=str(shader.GetPath())
        if path in seen:return
        seen.add(path)
        for inp in shader.GetInputs():
            source=inp.GetConnectedSource()
            if source:
                api,name,kind=source
                if kind==UsdShade.AttributeType.Output:
                    child=UsdShade.Shader(api.GetPrim())
                    if child:self.discover_uvs(child,seen)
                    else:
                        output=api.GetOutput(name);connection=output.GetConnectedSource() if output else None
                        if connection:self.discover_uvs(UsdShade.Shader(connection[0].GetPrim()),seen)
        sid=str(shader.GetIdAttr().Get() or '')
        if sid=='UsdUVTexture' or sid.startswith(('ND_image_','ND_tiledimage_')):
            st=shader.GetInput('st') or shader.GetInput('texcoord');source=st.GetConnectedSource() if st else None
            try:name=self.uv_binding(UsdShade.Shader(source[0].GetPrim()))[0] if source else 'st'
            except Exception:return # Full material resolution will report the unsupported graph.
            if name not in self.texture_uv_names:self.texture_uv_names.append(name)

    def build_material(self,material):
        path=str(material.GetPath())
        shader=None;render_context=""
        for context in ('mtlx','','universalRenderContext'):
            computed=material.ComputeSurfaceSource(context)
            if computed and computed[0]: shader=computed[0];render_context=context;break
        value=linked_material(material,{'version':'1.1.2','name':str(material.GetPrim().GetName()),'inputs':{},'usdPath':path})
        if shader:
            sid=str(shader.GetIdAttr().Get() or '')
            self.material_color_space='ACEScg' if 'openpbr' in sid.lower() or 'open_pbr' in sid.lower() else 'lin_rec709'
            self.material_color_space=shader.GetPrim().GetCustomDataByKey('beaver:colorSpace') or self.material_color_space
            value['usdShaderId']=sid;value['usdRenderContext']=render_context
            if sid=='UsdPreviewSurface': mapping=PREVIEW
            elif 'open_pbr_surface' in sid.lower() or 'openpbr' in sid.lower(): mapping={name:name for name in OPENPBR}
            else:
                mapping={};self.warn('Unsupported surface shader '+sid+' at '+path)
            for source,target in mapping.items():
                try:
                    resolved=self.resolve_input(shader.GetInput(source),target)
                    if resolved is not None:
                        unit=shader.GetInput(source).GetAttr().GetCustomDataByKey('beaver:unit')
                        if unit:resolved['unit']=unit
                        value['inputs'][target]=resolved
                except Exception as error: self.warn(path+'/'+target+': '+str(error))
            if sid=='UsdPreviewSurface' and 'emission_color' in value['inputs']: value['inputs']['emission_luminance']={'value':[1.]*3}
            if sid=='UsdPreviewSurface' and shader.GetInput('useSpecularWorkflow').Get(self.time): self.warn('USD Preview specular workflow is approximated at '+path)
            if shader.GetInput('displacement') and (shader.GetInput('displacement').HasConnectedSource() or shader.GetInput('displacement').Get(self.time)):
                self.warn('Displacement is not evaluated at '+path)
        else: self.warn('No supported USD surface terminal at '+path)
        return value

    def binding(self, prim):
        bound=UsdShade.MaterialBindingAPI(prim).ComputeBoundMaterial(UsdShade.Tokens.allPurpose)[0]
        return self.material(bound)

    def primvar(self, mesh, name):
        pv=UsdGeom.PrimvarsAPI(mesh).FindPrimvarWithInheritance(name)
        return (pv.ComputeFlattened(self.time),str(pv.GetInterpolation())) if pv and pv.HasValue() else (None,'')

    def sample(self, values, interpolation, face, vertex, corner, default):
        if values is None or len(values)==0: return default
        index={'constant':0,'uniform':face,'vertex':vertex,'varying':vertex,'faceVarying':corner}.get(interpolation,vertex)
        if index>=len(values): raise ValueError('Primvar index exceeds authored data')
        return values[index]

    def mesh(self, prim, world=None, label=None):
        mesh=UsdGeom.Mesh(prim);points=mesh.GetPointsAttr().Get(self.time);counts=mesh.GetFaceVertexCountsAttr().Get(self.time);indices=mesh.GetFaceVertexIndicesAttr().Get(self.time)
        if points is None or counts is None or indices is None: self.warn('Incomplete mesh '+str(prim.GetPath()));return
        binding=self.binding(prim);face_materials={}
        for subset in UsdShade.MaterialBindingAPI(prim).GetMaterialBindSubsets():
            subset_material=self.binding(subset.GetPrim())
            for face in subset.GetIndicesAttr().Get(self.time) or []: face_materials[int(face)]=subset_material
        world=world or self.xforms.GetLocalToWorldTransform(prim)
        if not self.options.get('scalarMesh',False):
            from usd_mesh import export_mesh
            start=self.triangle_count
            self.triangle_count+=export_mesh(self,mesh,points,counts,indices,world,binding,face_materials)
            return {'path':label or str(prim.GetPath()),'triangleStart':start,'triangleCount':self.triangle_count-start,'material':binding}
        if sum(counts)!=len(indices) or any(c<0 for c in counts) or any(i<0 or i>=len(points) for i in indices): raise ValueError('Invalid topology at '+str(prim.GetPath()))
        normal_matrix=world.GetInverse().GetTranspose() if world.GetDeterminant()!=0 else None
        transformed=[self.convert(world.Transform(Gf.Vec3d(p))) for p in points]
        normal_values,normal_interp=self.primvar(mesh,'normals')
        if normal_values is None: normal_values=mesh.GetNormalsAttr().Get(self.time);normal_interp=str(mesh.GetNormalsInterpolation())
        scheme=str(mesh.GetSubdivisionSchemeAttr().Get(self.time));holes=set(mesh.GetHoleIndicesAttr().Get(self.time) or [])
        smooth=None
        if normal_values is None and scheme not in ('none','bilinear'):
            smooth=[[0.,0.,0.] for _ in points];offset=0
            for face,count in enumerate(counts):
                face_indices=list(indices[offset:offset+count]);offset+=count
                if count<3 or face in holes: continue
                for j,index in enumerate(face_indices):
                    a=unit(sub(points[face_indices[j-1]],points[index]));b=unit(sub(points[face_indices[(j+1)%count]],points[index]));n=unit(cross(b,a));angle=math.acos(max(-1.,min(1.,dot(a,b))))
                    for c in range(3): smooth[index][c]+=n[c]*angle
            smooth=[unit(n) for n in smooth]
        if scheme not in ('none','bilinear'): self.warn('Subdivision control cages are rendered with smooth normals, not limit-surface tessellation: '+str(prim.GetPath()))
        names=self.texture_uv_names or ['st'];uvs=[self.primvar(mesh,name) for name in names[:2]]
        while len(uvs)<2: uvs.append(uvs[0] if uvs else (None,''))
        orientation=str(mesh.GetOrientationAttr().Get(self.time));reverse=(world.GetDeterminant()<0) != (orientation=='leftHanded')
        offset=0;start=self.triangle_count
        for face,count in enumerate(counts):
            corners=list(indices[offset:offset+count]);base=offset;offset+=count
            if count<3 or face in holes: continue
            face_points=[points[i] for i in corners]
            try: tris=triangulate(face_points)
            except Exception as error: self.warn(str(error)+' at '+str(prim.GetPath()));continue
            for tri in tris:
                order=list(tri)
                if reverse: order[1],order[2]=order[2],order[1]
                positions=[transformed[corners[i]] for i in order];geometric=unit(cross(sub(positions[1],positions[0]),sub(positions[2],positions[0])))
                if dot(geometric,geometric)<0.5: continue
                normals=[];uv0=[];uv1=[]
                for corner in order:
                    vertex=corners[corner]
                    normal=self.sample(normal_values,normal_interp,face,vertex,base+corner,None)
                    if normal is None and smooth is not None: normal=smooth[vertex]
                    normals.append(unit(self.convert(normal_matrix.TransformDir(Gf.Vec3d(normal)),True)) if normal is not None and normal_matrix is not None else geometric)
                    for channel,out in zip(uvs,(uv0,uv1)):
                        value=self.sample(channel[0],channel[1],face,vertex,base+corner,(0.,0.));out.extend((float(value[0]),float(value[1])))
                flat=[c for p in positions for c in p]+[c for n in normals for c in n]+uv0+uv1
                if not all(math.isfinite(v) for v in flat): raise ValueError('Non-finite mesh data at '+str(prim.GetPath()))
                self.file.write(struct.pack('<30fI',*flat,face_materials.get(face,binding)));self.triangle_count+=1
        return {'path':label or str(prim.GetPath()),'triangleStart':start,'triangleCount':self.triangle_count-start,'material':binding}

    def finite_light(self, prim):
        kind=str(prim.GetTypeName())
        if kind not in ('RectLight','SphereLight'): return False
        def value(name,default):
            v=prim.GetAttribute('inputs:'+name).Get(self.time)
            return default if v is None else v
        world=self.xforms.GetLocalToWorldTransform(prim)
        energy=max(0.,float(value('intensity',1.)))*2.**float(value('exposure',0.))
        color=vector(value('color',[1.,1.,1.]),[1.,1.,1.])
        points=[];faces=[]
        if kind=='RectLight':
            w=float(value('width',1.));h=float(value('height',1.))
            points=[(-w/2,-h/2,0),(w/2,-h/2,0),(w/2,h/2,0),(-w/2,h/2,0)]
            faces=[(0,2,1),(0,3,2)]
            right=world.TransformDir(Gf.Vec3d(w,0,0));up=world.TransformDir(Gf.Vec3d(0,h,0));area=Gf.Cross(right,up).GetLength()
        else:
            radius=float(value('radius',0.5));rings=12;slices=24
            for y in range(rings+1):
                theta=math.pi*y/rings
                for x in range(slices):
                    phi=2*math.pi*x/slices;points.append((radius*math.sin(theta)*math.cos(phi),radius*math.cos(theta),radius*math.sin(theta)*math.sin(phi)))
            for y in range(rings):
                for x in range(slices):
                    a=y*slices+x;b=y*slices+(x+1)%slices;c=(y+1)*slices+x;d=(y+1)*slices+(x+1)%slices
                    faces.extend(((a,b,c),(b,d,c)))
            area=4*math.pi*radius*radius*world.TransformDir(Gf.Vec3d(1,0,0)).GetLength()*world.TransformDir(Gf.Vec3d(0,1,0)).GetLength()
        if area<=1e-12:
            self.warn('Zero-area finite light is not rendered: '+str(prim.GetPath()));return False
        if energy<=0:return False
        if value('texture:file',None):self.warn('Light textures are not evaluated for '+str(prim.GetPath()))
        if float(value('diffuse',1.))!=1. or float(value('specular',1.))!=1.:self.warn('Per-lobe light multipliers are not evaluated for '+str(prim.GetPath()))
        radiance=[c*energy/(area if bool(value('normalize',False)) else 1.) for c in color]
        material=self.add_material({'version':'1.1.2','name':str(prim.GetName())+' light','beaverAnalyticLight':True,'inputs':{'base_weight':{'value':[0.]*3},'specular_weight':{'value':[0.]*3},'emission_color':{'value':radiance},'emission_luminance':{'value':[1.]*3}}},str(prim.GetPath())+'#light')
        positions=[self.convert(world.Transform(Gf.Vec3d(p))) for p in points]
        for face in faces:
            p=[positions[i] for i in face];normal=unit(cross(sub(p[1],p[0]),sub(p[2],p[0])))
            if dot(normal,normal)<0.5: continue
            if world.GetDeterminant()<0: p[1],p[2]=p[2],p[1];normal=[-v for v in normal]
            flat=[v for point in p for v in point]+normal*3+[0.]*12
            self.file.write(struct.pack('<30fI',*flat,material));self.triangle_count+=1
        if bool(value('enableColorTemperature',False)): self.warn('Color temperature is not evaluated for '+str(prim.GetPath()))
        return True

    def run(self):
        self.progress('Composing USD layers, references and payloads')
        prims=list(Usd.PrimRange(self.stage.GetPseudoRoot(),Usd.TraverseInstanceProxies()))
        if any(p.IsA(UsdSkel.Root) for p in prims):
            try:
                self.progress('Evaluating skeletal pose')
                if not UsdSkel.BakeSkinning(Usd.PrimRange(self.stage.GetPseudoRoot()),Gf.Interval(self.time_value,self.time_value)): self.warn('Some skeletal bindings could not be baked')
                self.xforms.Clear()
            except Exception as error: self.warn('Skeletal pose evaluation failed: '+str(error))
        # Resolve bindings first so each mesh samples the same named UV slots as its textures.
        self.progress('Resolving materials and texture assets')
        for prim in prims:
            if prim.IsA(UsdGeom.Mesh):
                self.binding(prim)
                for subset in UsdGeom.Subset.GetAllGeomSubsets(UsdGeom.Imageable(prim)): self.binding(subset.GetPrim())
        preferred=[name for name in ('st','st0','UVMap','uv') if name in self.texture_uv_names]
        self.texture_uv_names=preferred+[n for n in self.texture_uv_names if n not in preferred]
        if not self.texture_uv_names: self.texture_uv_names=['st','st1']
        prototypes=[]
        for prim in prims:
            if prim.IsA(UsdGeom.PointInstancer): prototypes.extend(UsdGeom.PointInstancer(prim).GetPrototypesRel().GetTargets())
        variants=[]
        for n,prim in enumerate(prims):
            if prim.IsPseudoRoot(): continue
            path=str(prim.GetPath());visible=not UsdGeom.Imageable(prim) or UsdGeom.Imageable(prim).ComputeVisibility(self.time)!=UsdGeom.Tokens.invisible
            purpose=str(UsdGeom.Imageable(prim).ComputePurpose()) if UsdGeom.Imageable(prim) else 'default'
            node={'path':path,'parent':str(prim.GetParent().GetPath()),'name':str(prim.GetName()),'type':str(prim.GetTypeName()),'visible':visible,'purpose':purpose,'worldTransform':matrix(self.xforms.GetLocalToWorldTransform(prim)),'triangleCount':0,'triangleStart':self.triangle_count}
            for name in prim.GetVariantSets().GetNames():
                vs=prim.GetVariantSet(name);variants.append({'prim':path,'set':name,'options':vs.GetVariantNames(),'selected':vs.GetVariantSelection()})
            in_prototype=any(prim.GetPath().HasPrefix(p) for p in prototypes)
            render=visible and purpose in ('default','render') and not in_prototype
            if render and prim.IsA(UsdGeom.Mesh): node.update(self.mesh(prim) or {})
            elif render and prim.IsA(UsdGeom.PointInstancer):
                instancer=UsdGeom.PointInstancer(prim);targets=instancer.GetPrototypesRel().GetTargets();proto_indices=instancer.GetProtoIndicesAttr().Get(self.time) or []
                transforms=instancer.ComputeInstanceTransformsAtTime(self.time,self.time,UsdGeom.PointInstancer.IncludeProtoXform,UsdGeom.PointInstancer.IgnoreMask)
                mask=instancer.ComputeMaskAtTime(self.time);parent=self.xforms.GetLocalToWorldTransform(prim)
                for index,proto_index in enumerate(proto_indices):
                    if mask and not mask[index]: continue
                    root=self.stage.GetPrimAtPath(targets[proto_index])
                    for child in Usd.PrimRange(root,Usd.TraverseInstanceProxies()):
                        if child.IsA(UsdGeom.Mesh):
                            relative,_=self.xforms.ComputeRelativeTransform(child,root)
                            record=self.mesh(child,relative*transforms[index]*parent,path+'/instance_'+str(index)+str(child.GetPath().MakeRelativePath(root.GetPath())))
                            if record: self.prims.append({**record,'parent':path,'name':'Instance '+str(index),'type':'MeshInstance','visible':True})
            elif not in_prototype and prim.IsA(UsdGeom.Camera):
                # Visibility controls renderable geometry, not whether an authored
                # camera can be selected by the UI or an MCP client.
                camera=UsdGeom.Camera(prim);self.cameras.append({'path':path,'name':str(prim.GetName()),'visible':visible,'worldTransform':node['worldTransform'],'focalLength':float(camera.GetFocalLengthAttr().Get(self.time)),'verticalAperture':float(camera.GetVerticalApertureAttr().Get(self.time)),'projection':str(camera.GetProjectionAttr().Get(self.time)),'focusDistance':float(camera.GetFocusDistanceAttr().Get(self.time)),'fStop':float(camera.GetFStopAttr().Get(self.time))})
            elif render and prim.GetTypeName().endswith('Light'):
                self.lights.append({'path':path,'type':str(prim.GetTypeName()),'worldTransform':node['worldTransform']})
                self.finite_light(prim)
                if prim.GetTypeName()=='DomeLight':
                    asset=prim.GetAttribute('inputs:texture:file').Get(self.time)
                    if asset:self.pending_domes.append((asset,prim.GetAttribute('inputs:texture:file'),self.xforms.GetLocalToWorldTransform(prim)))
            elif render and prim.GetTypeName() in ('BasisCurves','NurbsCurves','Points','Volume','Cube','Sphere','Cylinder','Cone','Capsule','Plane'):
                self.warn('Geometry type is not yet rendered: '+prim.GetTypeName()+' at '+path)
            self.prims.append(node)
            if n%10==0: self.progress('Converting meshes: '+str(self.triangle_count)+' triangles')
        self.file.close()
        if self.triangle_count==0: raise ValueError('The composed USD stage has no renderable polygon meshes')
        if any(x['type'] not in ('RectLight','SphereLight','DomeLight') for x in self.lights): self.warn('Only rectangle, sphere and dome light types are rendered')
        requested_levels, effective_levels = subdivision_levels(self.options)
        metadata={'fileName':self.options.get('name',pathlib.Path(self.source).name),'version':'.'.join(map(str,Usd.GetVersion())),'upAxis':self.up,'metersPerUnit':self.meters,'time':self.time_value,'startTime':self.stage.GetStartTimeCode(),'endTime':self.stage.GetEndTimeCode(),'timeCodesPerSecond':self.stage.GetTimeCodesPerSecond(),'prims':self.prims,'variants':variants,'diagnostics':self.diagnostics,'cameras':self.cameras,'lights':self.lights,'uvSets':self.texture_uv_names[:2],'recoveredMaterialX':self.recovered_materials,'recoveredMaterialXOverrides':self.recovered_overrides,'subdivisionLevels':effective_levels,'requestedSubdivisionLevels':requested_levels,'adaptiveLodBias':self.options.get('adaptiveLodBias')}
        settings={'orthographic':False,'focalLength':50.,'keyIntensity':1300.,'fillIntensity':450.,'environmentIntensity':1.,'transparent':False,'groundShadows':False,'resolution':2048,'background':[0.055,0.065,0.08],'outputAspectRatio':16./9.,'rustPreviewSamples':128,'pathTraceSamples':256,'pathTraceBounces':12,'denoise':True}
        if any(m.get('beaverAnalyticLight') for m in self.materials): settings['keyIntensity']=0.;settings['fillIntensity']=0.
        def write_header(name):
            metadata['timings']=self.timings
            metadata['diagnostics']=self.diagnostics
            result={'formatVersion':1,'name':metadata['fileName'],'materials':self.materials,'triangleCount':self.triangle_count,'settings':settings,'usd':metadata}
            temporary=self.output/(name+'.next');temporary.write_text(json.dumps(result,allow_nan=False,separators=(',',':')));os.replace(temporary,self.output/name)
        self.timings['geometryReadyMs']=(time.perf_counter()-self.started)*1000
        write_header('Geometry.json')
        materials_started=time.perf_counter()
        self.progress('Geometry ready · loading OpenPBR materials')
        self.defer_materials=False
        for index,material in self.pending_materials:
            self.progress('Loading OpenPBR material '+str(index)+' / '+str(len(self.pending_materials)))
            self.materials[index]=self.build_material(material)
        for material in self.materials:
            for value in material['inputs'].values():
                texture=value.get('texture')
                if texture:
                    name=texture['usdPrimvar'];index=self.texture_uv_names.index(name)
                    if index>1: self.warn('UV set beyond the two renderer slots: '+name)
                    texture['texcoord']=min(index,1)
        for asset,attribute,world in self.pending_domes:
            if self.environment is None:
                try:
                    data,name,_=self.asset_bytes(asset,attribute);ext=pathlib.Path(name).suffix.lower() or '.hdr';(self.output/('Environment'+ext)).write_bytes(data);self.environment='Environment'+ext
                    prim=attribute.GetPrim()
                    def light_input(name,default):
                        value=prim.GetAttribute('inputs:'+name).Get(self.time)
                        return default if value is None else value
                    settings['sceneEnvironmentTint']=list(light_input('color',[1.,1.,1.]))
                    settings['sceneEnvironmentIntensity']=max(0.,float(light_input('intensity',1.)))*2.**float(light_input('exposure',0.))
                    inverse=world.GetInverse()
                    axes=(Gf.Vec3d(1,0,0),Gf.Vec3d(0,1,0),Gf.Vec3d(0,0,1))
                    if self.up=='Z':
                        axes=(axes[0],axes[2],-axes[1])
                    columns=[]
                    for axis in axes:
                        direction=inverse.TransformDir(axis)
                        if self.up=='Z': direction=Gf.Vec3d(direction[0],direction[2],-direction[1])
                        columns.extend([*direction,0.])
                    settings['sceneEnvironmentTransform']=columns+[0.,0.,0.,1.]
                except Exception as error:self.warn(str(error))
        self.timings['materialsMs']=(time.perf_counter()-materials_started)*1000
        package_started=time.perf_counter()
        self.progress('Packaging source USD and dependencies')
        package=self.output/'Source.usdz'
        try:
            package_source=self.source
            if self.materialx_layer.rootPrims:
                overlay=self.output/'MaterialOverrides.usda';self.materialx_layer.Export(str(overlay))
                wrapper=Usd.Stage.CreateNew(str(self.output/'Composed.usda'));wrapper.GetRootLayer().subLayerPaths=[str(overlay),self.source]
                UsdGeom.SetStageUpAxis(wrapper,self.up);UsdGeom.SetStageMetersPerUnit(wrapper,self.meters);wrapper.SetStartTimeCode(self.stage.GetStartTimeCode());wrapper.SetEndTimeCode(self.stage.GetEndTimeCode());wrapper.SetTimeCodesPerSecond(self.stage.GetTimeCodesPerSecond());wrapper.GetRootLayer().Save()
                package_source=wrapper.GetRootLayer().identifier
            if package_source==self.source and pathlib.Path(self.source).suffix.lower()=='.usdz': shutil.copy2(self.source,package)
            elif not UsdUtils.CreateNewUsdzPackage(Sdf.AssetPath(package_source),str(package)): self.warn('Source USD package could not be created; keep the original dependencies')
        except Exception as error: self.warn('Source packaging: '+str(error))
        self.timings['packageMs']=(time.perf_counter()-package_started)*1000
        self.timings['sdkTotalMs']=(time.perf_counter()-self.started)*1000
        write_header('Import.json')
        self.progress('Loading '+str(self.triangle_count)+' triangles into the Rust renderer')

if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--input',required=True);parser.add_argument('--output',required=True);parser.add_argument('--request',required=True);args=parser.parse_args()
    try:
        options=json.loads(pathlib.Path(args.request).read_text())
        Importer(args.input,args.output,options).run()
    except Exception:
        traceback.print_exc();sys.exit(1)
