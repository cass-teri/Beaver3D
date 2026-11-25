"""Bounded pointwise MaterialX graph baking for USD OpenPBR inputs.
RGB is evaluated in linear light. Results keep the source resolution within a texel
budget; 8-bit sources in [0,1] bake to 8-bit PNG (sRGB for colours), everything else
to lossless 16-bit linear PNG.
Graphs with incompatible UV placement/dimensions are rejected, never resampled.
"""
import base64, hashlib, io, json, pathlib, struct, tempfile, zlib
import numpy as np
from PIL import Image
from pxr import UsdShade
from usd_color import COLORS, convert as convert_color
from usd_udim import ATLAS_EDGE_LIMIT

# Graphs evaluate whole images in float32 numpy arrays; bound the working set
# (one RGBA plane at the budget is 512 MiB) rather than the edge length, so UDIM
# atlases bake at their imported resolution.
GRAPH_TEXEL_BUDGET=1<<25

def high_precision(encoded):
    """True when a source image carries more than 8 bits per channel."""
    data=base64.b64decode(encoded)
    if data.startswith(b'\x89PNG'):return data[24]==16
    with Image.open(io.BytesIO(data)) as image:return image.mode not in ('1','L','LA','P','RGB','RGBA')

class Value:
    def __init__(self,data,placement=None): self.data=np.asarray(data,dtype=np.float32);self.placement=placement

def combine(values, operation):
    textures=[v for v in values if v.placement is not None]
    if textures:
        first=textures[0]
        if any(v.placement!=first.placement or v.data.shape!=first.data.shape for v in textures):
            raise ValueError('Graph images must share dimensions, UV set, scale and offset')
    return Value(operation(*[v.data for v in values]),textures[0].placement if textures else None)

def png16(data):
    data=np.clip(data,0,1);height,width,_=data.shape
    rows=(data*65535+0.5).astype('>u2').tobytes();stride=width*6
    raw=b''.join(b'\0'+rows[y*stride:(y+1)*stride] for y in range(height))
    def chunk(kind,content): return struct.pack('>I',len(content))+kind+content+struct.pack('>I',zlib.crc32(kind+content)&0xffffffff)
    return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',width,height,16,2,0,0,0))+chunk(b'IDAT',zlib.compress(raw))+chunk(b'IEND',b'')

def pixels_full(encoded):
    data=base64.b64decode(encoded)
    if data.startswith(b'\x89PNG') and data[24]==16:
        import png
        width,height,rows,info=png.Reader(bytes=data).asDirect()
        if max(width,height)>ATLAS_EDGE_LIMIT:raise ValueError(f'Graph baking image exceeds {ATLAS_EDGE_LIMIT} pixels')
        image=np.vstack([np.asarray(row,dtype=np.float32) for row in rows]).reshape(height,width,info['planes'])/65535.
        if info['greyscale']:
            rgb=np.repeat(image[...,:1],3,axis=2);alpha=image[...,1:2] if info.get('alpha') else np.ones((height,width,1))
        else:rgb=image[...,:3];alpha=image[...,3:4] if info.get('alpha') else np.ones((height,width,1))
        return np.concatenate((rgb,alpha),axis=2).astype(np.float32)
    with Image.open(io.BytesIO(data)) as image:
        if max(image.size)>ATLAS_EDGE_LIMIT:raise ValueError(f'Graph baking image exceeds {ATLAS_EDGE_LIMIT} pixels')
        if image.mode.startswith('I;16') or image.mode=='I':
            value=np.asarray(image,dtype=np.float32)/65535.
            return np.concatenate((np.repeat(value[...,None],3,axis=2),np.ones((*value.shape,1))),axis=2).astype(np.float32)
        return np.asarray(image.convert('RGBA'),dtype=np.float32)/255.

def pixels(encoded,budget=GRAPH_TEXEL_BUDGET):
    image=pixels_full(encoded);height,width=image.shape[:2]
    if width*height<=budget:return image
    factor=(budget/(width*height))**0.5;size=(max(1,int(width*factor)),max(1,int(height*factor)))
    # Source UNORM images have a bounded range. Lanczos overshoot must not turn
    # otherwise valid encoded normal maps into signed-vector graph outputs.
    return np.clip(np.stack([np.asarray(Image.fromarray(image[...,c]).resize(size,Image.Resampling.LANCZOS)) for c in range(4)],axis=2),0,1)

def exact_8bit(data,parameter):
    """Return uint8 codes when a [0,1] result is exactly representable in 8 bits."""
    if data.min()<0 or data.max()>1:return None
    if parameter in COLORS:data=np.where(data<=0.0031308,data*12.92,1.055*np.power(data,1/2.4)-0.055)
    codes=data*255
    rounded=np.rint(codes)
    if np.abs(codes-rounded).max()>0.02:return None
    return rounded.astype(np.uint8)

class Evaluator:
    def __init__(self, importer, parameter):
        self.importer=importer;self.parameter=parameter;self.nodes=0;self.image_cache={};self.precise=False
        self.working_space=getattr(importer,'material_color_space','lin_rec709') if parameter in COLORS else 'raw'
    def load(self,encoded):
        self.precise|=high_precision(encoded)
        return pixels(encoded)
    def input(self,inp,seen=None,default=None):
        seen=set() if seen is None else seen
        if not inp: return Value([default]*3) if default is not None else None
        path=str(inp.GetAttr().GetPath())
        if path in seen: raise ValueError('Cyclic shading graph at '+path)
        if len(seen)>64: raise ValueError('Shading graph exceeds 64 levels')
        seen=seen|{path};source=inp.GetConnectedSource()
        if not source:
            raw=inp.Get(self.importer.time)
            value=None if raw is None else np.asarray(raw,dtype=np.float32).reshape(-1)
            if value is not None:
                value=np.repeat(value,3) if value.size==1 else value[:3]
                if value.size!=3: raise ValueError('Graph input requires a scalar or three components')
                if self.parameter in COLORS and str(inp.GetTypeName()).startswith('color'):
                    source_space=inp.GetAttr().GetColorSpace() or self.working_space
                    value=convert_color(value,source_space,self.working_space)
            return Value(value) if value is not None else (Value([default]*3) if default is not None else None)
        api,name,kind=source
        if kind==UsdShade.AttributeType.Input: return self.input(api.GetInput(name),seen,default)
        shader=UsdShade.Shader(api.GetPrim())
        if not shader: return self.input(api.GetOutput(name),seen,default)
        self.nodes+=1
        if self.nodes>256: raise ValueError('Shading graph exceeds 256 evaluations')
        sid=str(shader.GetIdAttr().Get() or '')
        node=sid.removeprefix('ND_').split('_')[0].lower()
        get=lambda name,default=0.:self.input(shader.GetInput(name),seen,default)
        if node=='ramp4':
            coord=shader.GetInput('texcoord');source=coord.GetConnectedSource() if coord else None
            name,scale,offset=self.importer.uv_binding(UsdShade.Shader(source[0].GetPrim())) if source else ('st',[1.,1.],[0.,0.])
            if name not in self.importer.texture_uv_names:self.importer.texture_uv_names.append(name)
            edge=512;u=(np.arange(edge,dtype=np.float32)+0.5)/edge;v=1-u
            s=u[None,:,None];t=v[:,None,None]
            bl=get('valuebl').data;br=get('valuebr').data;tl=get('valuetl').data;tr=get('valuetr').data
            data=(bl*(1-s)+br*s)*(1-t)+(tl*(1-s)+tr*s)*t
            return Value(data,{'scale':scale,'offset':offset,'texcoord':0,'usdPrimvar':name})
        if node=='heighttonormal':
            height=get('in');strength=get('scale',1).data
            if height.placement is None:return Value([0.5,0.5,1.])
            data=height.data[...,0];rows,columns=data.shape
            du=(np.roll(data,-1,axis=1)-np.roll(data,1,axis=1))*columns*0.5*height.placement['scale'][0]
            dv=(np.roll(data,1,axis=0)-np.roll(data,-1,axis=0))*rows*0.5*height.placement['scale'][1]
            normal=np.stack((-du,-dv,np.ones_like(data)),axis=-1)
            normal[...,:2]*=strength[...,0:2]/16.
            normal/=np.maximum(np.linalg.norm(normal,axis=-1,keepdims=True),1e-20)
            return Value(normal*0.5+0.5,height.placement)
        if sid=='UsdUVTexture' or node in ('image','tiledimage'):
            texture,multiplier=self.importer.texture(shader,str(name),self.parameter,seen)
            key=(texture['data'],texture['colorSpace'])
            if key not in self.image_cache:self.image_cache[key]=self.load(texture['data'])
            rgba=self.image_cache[key]
            rgb=rgba[...,:3]
            if self.parameter in COLORS:
                source_space=texture.get('sourceColorSpace',texture['colorSpace'])
                if source_space.lower()!='raw':rgb=convert_color(rgb,source_space,self.working_space)
            elif texture['colorSpace']=='sRGB': rgb=np.where(rgb<=0.04045,rgb/12.92,((rgb+0.055)/1.055)**2.4)
            channel=texture['channel']
            data=rgb if channel==4 else np.repeat((rgba[...,3:4] if channel==3 else rgb[...,channel:channel+1]),3,axis=2)
            return Value(data*np.asarray(multiplier),{k:texture[k] for k in ('scale','offset','texcoord','usdPrimvar')})
        if node=='constant': return get('value')
        if node=='multiply': return combine([get('in1',1),get('in2',1)],lambda a,b:a*b)
        if node=='add': return combine([get('in1'),get('in2')],lambda a,b:a+b)
        if node=='subtract': return combine([get('in1'),get('in2')],lambda a,b:a-b)
        if node=='divide': return combine([get('in1'),get('in2',1)],lambda a,b:np.divide(a,b,out=np.zeros(np.broadcast_shapes(a.shape,b.shape),dtype=np.float32),where=np.abs(b)>1e-12))
        if node=='mix': return combine([get('bg'),get('fg'),get('mix',0.5)],lambda a,b,t:a*(1-t)+b*t)
        if node=='invert': return combine([get('in'),get('amount',1)],lambda a,b:b-a)
        if node in ('convert','dot'): return get('in')
        if node in ('extract','separate3','separate4'):
            # Request RGBA at the leaf so alpha extraction is not discarded.
            source_input=shader.GetInput('in');connection=source_input.GetConnectedSource()
            index=int(shader.GetInput('index').Get(self.importer.time) or 0) if node=='extract' else {'outr':0,'outg':1,'outb':2,'outa':3,'outx':0,'outy':1,'outz':2}.get(str(name).lower(),0)
            if index not in range(4): raise ValueError('Invalid extract channel')
            if connection and UsdShade.Shader(connection[0].GetPrim()):
                leaf=UsdShade.Shader(connection[0].GetPrim());leafid=str(leaf.GetIdAttr().Get() or '')
                if leafid=='UsdUVTexture' or leafid.startswith(('ND_image_','ND_tiledimage_')):
                    texture,multiplier=self.importer.texture(leaf,('r','g','b','a')[index],self.parameter,seen)
                    # Reuse a tiny synthetic output adapter by decoding the selected leaf here.
                    key=(texture['data'],texture['colorSpace'])
                    if key not in self.image_cache:self.image_cache[key]=self.load(texture['data'])
                    rgba=self.image_cache[key]
                    data=rgba[...,index:index+1]
                    if index<3 and texture['colorSpace']=='sRGB': data=np.where(data<=0.04045,data/12.92,((data+0.055)/1.055)**2.4)
                    return Value(np.repeat(data,3,axis=2)*np.asarray(multiplier),{k:texture[k] for k in ('scale','offset','texcoord','usdPrimvar')})
            value=get('in')
            if index>2: raise ValueError('Alpha extraction requires a direct image input')
            return Value(np.repeat(value.data[...,index:index+1],3,axis=-1),value.placement)
        if node=='combine3': return combine([get('in1'),get('in2'),get('in3')],lambda a,b,c:np.stack(np.broadcast_arrays(a[...,0],b[...,0],c[...,0]),axis=-1))
        if node=='colorcorrect':
            allowed={'in','gamma','contrast','contrastpivot','gain','lift','exposure'}
            if any(i.GetBaseName() not in allowed for i in shader.GetInputs()):raise ValueError('Unsupported colorcorrect control at '+str(shader.GetPath()))
            def correct(x,g,c,p,a,l,e):
                if np.any(g<=0):raise ValueError('Colorcorrect gamma must be positive')
                return (((np.maximum(x,0)**(1/g)*(1-l)+l)*a-p)*c+p)*2**e
            return combine([get('in'),get('gamma',1),get('contrast',1),get('contrastpivot',0.5),get('gain',1),get('lift'),get('exposure')],correct)
        if node=='clamp': return combine([get('in'),get('low'),get('high',1)],lambda a,b,c:np.clip(a,b,c))
        if node=='power': return combine([get('in1'),get('in2',1)],lambda a,b:np.maximum(a,0)**b)
        if node=='remap': return combine([get('in'),get('inlow'),get('inhigh',1),get('outlow'),get('outhigh',1)],lambda x,a,b,c,d:c+(x-a)/np.where(np.abs(b-a)>1e-12,b-a,1)*(d-c))
        if node=='normalmap':
            # Preserve encoded tangent normals; the renderer decodes and builds TBN.
            return combine([get('in'),get('scale',1)],lambda a,s:np.concatenate(((a[...,:2]-0.5)*s[...,:2]+0.5,a[...,2:3]),axis=-1))
        raise ValueError('Unsupported shading node '+sid+' at '+str(shader.GetPath()))

    def fingerprint(self,inp,seen=None,memo=None):
        seen=set() if seen is None else seen;memo={} if memo is None else memo
        if not inp:return None
        path=str(inp.GetAttr().GetPath())
        if path in seen or len(seen)>64:raise ValueError('Cyclic or excessive graph depth')
        seen=seen|{path};source=inp.GetConnectedSource()
        if not source:return repr(inp.Get(self.importer.time))
        api,name,kind=source
        if kind==UsdShade.AttributeType.Input:return self.fingerprint(api.GetInput(name),seen,memo)
        shader=UsdShade.Shader(api.GetPrim())
        if not shader:return self.fingerprint(api.GetOutput(name),seen,memo)
        key=(str(shader.GetPath()),str(name))
        if key in memo:return memo[key]
        sid=str(shader.GetIdAttr().Get() or '')
        if sid=='UsdUVTexture' or sid.startswith(('ND_image_','ND_tiledimage_')):
            texture,multiplier=self.importer.texture(shader,str(name),self.parameter,seen)
            result=[sid,{k:v for k,v in texture.items() if k not in ('data','filename')},hashlib.sha256(texture['data'].encode()).hexdigest(),multiplier]
        else:result=[sid,str(name),[(str(i.GetBaseName()),self.fingerprint(i,seen,memo)) for i in shader.GetInputs()]]
        memo[key]=result;return result

    def resolve(self, inp):
        key=hashlib.sha256(json.dumps([8,self.parameter,self.working_space,self.fingerprint(inp)],sort_keys=True).encode()).hexdigest()
        cache=pathlib.Path(tempfile.gettempdir())/'beaver-usd-graphs-v8';cache.mkdir(exist_ok=True);cached=cache/(key+'.json')
        try:return json.loads(cached.read_text())
        except (OSError,ValueError):pass
        value=self.input(inp)
        if value is None: return None
        if self.parameter in COLORS:value.data=convert_color(value.data,self.working_space)
        if not np.isfinite(value.data).all(): raise ValueError('Non-finite shading graph result')
        if value.placement is None: return {'value':value.data.tolist()}
        # Render inputs have nonnegative domains; clamp after the entire graph,
        # preserving negative intermediates through remap/color correction.
        if self.parameter not in ('geometry_normal','geometry_tangent','geometry_coat_normal','geometry_coat_tangent'):value.data=np.maximum(value.data,0)
        elif np.any(value.data<0):raise ValueError('Signed direction graph baking is not supported')
        scale=np.maximum(value.data.max(axis=(0,1)),1.)
        codes=exact_8bit(value.data,self.parameter) if not self.precise and (scale==1.).all() else None
        if codes is not None:
            # Channel shuffles of 8-bit sources (such as a Substance normal map's
            # inverted green) are exact in 8 bits. Keeping them 8-bit lets large
            # bakes use Beaver's compact texture storage instead of float texels
            # limited to 4096 pixels.
            space='sRGB' if self.parameter in COLORS else 'linear'
            encoded=io.BytesIO();Image.fromarray(codes,'RGB').save(encoded,format='PNG')
            texture={**value.placement,'data':base64.b64encode(encoded.getvalue()).decode('ascii'),'filename':'USD_'+self.parameter+'_baked.png','channel':4,'colorSpace':space}
        else:
            texture={**value.placement,'data':base64.b64encode(png16(value.data/scale)).decode('ascii'),'filename':'USD_'+self.parameter+'_baked.png','channel':4,'colorSpace':'linear'}
        result={'value':scale.tolist(),'texture':texture}
        temporary=cached.with_suffix('.'+str(id(self))+'.next');temporary.write_text(json.dumps(result));temporary.replace(cached)
        return result
