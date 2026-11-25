"""Bounded, cached UDIM atlases with portable USD UV overrides."""
import hashlib, json, pathlib, tempfile
from PIL import Image
from pxr import Sdf, UsdShade
from usd_materialx import copy_property

# Beaver keeps 8-bit textures up to this edge (assets.rs COMPACT_TEXTURE_LIMIT) and
# decodes each image within a 512 MiB allocation limit.
ATLAS_EDGE_LIMIT=16384
ATLAS_BYTE_LIMIT=512*1024*1024
# Per-tile resolution. 2048 keeps fabric weave and painted wear that 1024 lost, at
# four times the 1024 texel count; 4096 keeps source detail for 4K renders.
DEFAULT_TILE_SIZE=2048

def tile_edge(requested,source_edge,cols,rows):
    edge=min(int(requested),int(source_edge),ATLAS_EDGE_LIMIT//max(cols,rows))
    # RGBA after decode must stay within the renderer's allocation limit.
    edge=min(edge,int((ATLAS_BYTE_LIMIT/(4*cols*rows))**0.5))
    return max(1,edge)

def atlas(importer,shader,file_input,parameter):
    value=file_input.Get(importer.time);pattern=value.path
    if not pathlib.Path(pattern).is_absolute():
        stack=file_input.GetAttr().GetPropertyStack(importer.time)
        if stack:pattern=Sdf.ComputeAssetPathRelativeToLayer(stack[0].layer,pattern)
    path=pathlib.Path(pattern);prefix,suffix=path.name.split('<UDIM>',1);tiles=[]
    for candidate in sorted(path.parent.glob(prefix+'[1-9][0-9][0-9][0-9]'+suffix)):
        number=int(candidate.name[len(prefix):len(prefix)+4]);index=number-1001
        if index<0:continue
        stat=candidate.stat();tiles.append((index%10,index//10,str(candidate),stat.st_size,stat.st_mtime_ns))
    if not tiles:raise ValueError('No UDIM tiles for '+pattern)
    u0=min(t[0] for t in tiles);u1=max(t[0] for t in tiles);v0=min(t[1] for t in tiles);v1=max(t[1] for t in tiles);cols=u1-u0+1;rows=v1-v0+1
    if rows>100:raise ValueError('UDIM atlas exceeds 100 rows')
    # Use one resolution for every channel of a material so normal combine nodes
    # and packed maps retain identical dimensions and UV placement. Never upscale.
    source_edge=1
    for _,_,filename,_,_ in tiles:
        with Image.open(filename) as tile:source_edge=max(source_edge,*tile.size)
    requested=importer.options.get('udimTileSize') or DEFAULT_TILE_SIZE
    edge=tile_edge(requested,source_edge,cols,rows)
    key=hashlib.sha256(json.dumps([2,tiles,edge]).encode()).hexdigest()
    cache=pathlib.Path(tempfile.gettempdir())/'beaver-usd-atlases-v2';cache.mkdir(exist_ok=True);destination=cache/(key+'.png')
    if not destination.exists():
        image=Image.new('RGB',(cols*edge,rows*edge),(0,0,0))
        for u,v,filename,_,_ in tiles:
            with Image.open(filename) as tile:
                if max(tile.size)>16384:raise ValueError('UDIM tile exceeds 16384 pixels')
                if tile.mode.startswith('I;16') or tile.mode=='I':tile=tile.point(lambda p:p/257).convert('L')
                tile.thumbnail((edge,edge),Image.Resampling.LANCZOS)
                tile=tile.convert('RGB').resize((edge,edge),Image.Resampling.LANCZOS)
                image.paste(tile,((u-u0)*edge,(v1-v)*edge))
        temporary=destination.with_suffix('.'+str(id(importer))+'.next');image.save(temporary,format='PNG');temporary.replace(destination)
    # Rewrite only a private session. Packaging this overlay includes the atlas
    # and coordinate transform, so reload no longer depends on original tiles.
    transform=UsdShade.Shader.Define(importer.stage,shader.GetPath().AppendChild('__BeaverUdimTransform'));transform.CreateIdAttr('UsdTransform2d')
    coord=shader.GetInput('st') or shader.GetInput('texcoord')
    if not coord:coord=shader.CreateInput('texcoord',Sdf.ValueTypeNames.Float2)
    original=coord.GetConnectedSource()
    inp=transform.CreateInput('in',Sdf.ValueTypeNames.Float2)
    if original:inp.ConnectToSource(original[0],original[1],original[2])
    else:
        reader=UsdShade.Shader.Define(importer.stage,transform.GetPath().AppendChild('Reader'));reader.CreateIdAttr('UsdPrimvarReader_float2');reader.CreateInput('varname',Sdf.ValueTypeNames.Token).Set('st');reader.CreateOutput('result',Sdf.ValueTypeNames.Float2);inp.ConnectToSource(reader.ConnectableAPI(),'result')
    transform.CreateInput('scale',Sdf.ValueTypeNames.Float2).Set((1/cols,1/rows));transform.CreateInput('translation',Sdf.ValueTypeNames.Float2).Set((-u0/cols,-v0/rows));transform.CreateOutput('result',Sdf.ValueTypeNames.Float2)
    coord.ConnectToSource(transform.ConnectableAPI(),'result');file_input.Set(Sdf.AssetPath(str(destination)))
    scope=transform.GetPath();Sdf.CreatePrimInLayer(importer.materialx_layer,scope.GetParentPath());Sdf.CopySpec(importer.stage.GetSessionLayer(),scope,importer.materialx_layer,scope)
    copy_property(importer,coord.GetAttr());copy_property(importer,file_input.GetAttr())
    importer.warn(f'UDIM textures use cached atlases: at most {int(requested)} pixels per tile and {ATLAS_EDGE_LIMIT} per atlas; original source files are unchanged')
    return file_input.Get(importer.time)
