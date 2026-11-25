"""Bulk USD mesh conversion. Preserve face/corner order and the 124-byte ABI."""
import numpy as np


def normalized(v):
    return v/np.maximum(np.linalg.norm(v,axis=-1,keepdims=True),1e-20)


def export_mesh(importer, mesh, points, counts, indices, world, binding, face_materials):
    from usd_geometry_utils import triangulate
    from usd_subdivision import export as export_subdivision
    refined=export_subdivision(importer,mesh,points,counts,indices,world,binding,face_materials)
    if refined is not None:return refined
    points=np.asarray(points,dtype=np.float64);counts=np.asarray(counts,dtype=np.int64);indices=np.asarray(indices,dtype=np.int64)
    if np.any(counts<0) or counts.sum()!=indices.size or (indices.size and (indices.min()<0 or indices.max()>=len(points))): raise ValueError('Invalid USD topology')
    starts=np.cumsum(counts)-counts
    sizes=np.maximum(counts-2,0);offsets=np.cumsum(sizes)-sizes
    corners=np.full((sizes.sum(),3),-1,dtype=np.int64)
    triangle_faces=np.repeat(np.arange(len(counts)),sizes)
    triangles=np.flatnonzero(counts==3);corners[offsets[triangles]]=starts[triangles,None]+[0,1,2]
    quads=np.flatnonzero(counts==4)
    if len(quads):
        q=points[indices[starts[quads,None]+np.arange(4)]]
        normal=np.cross(q,np.roll(q,-1,axis=1)).sum(axis=1)
        axis=np.abs(normal).argmax(axis=1)
        axes=np.array([[1,2],[0,2],[0,1]])[axis]
        xy=np.take_along_axis(q,axes[:,None,:],axis=2)
        edges=np.roll(xy,-1,axis=1)-xy
        following=np.roll(edges,-1,axis=1)
        turns=edges[:,:,0]*following[:,:,1]-edges[:,:,1]*following[:,:,0]
        area=(xy[:,:,0]*np.roll(xy[:,:,1],-1,axis=1)-xy[:,:,1]*np.roll(xy[:,:,0],-1,axis=1)).sum(axis=1)
        extent=np.ptp(xy,axis=1).max(axis=1);eps=np.maximum(extent**2*1e-12,1e-20)
        convex=(np.sign(area[:,None])*turns>eps[:,None]).all(axis=1)
        fast=quads[convex]
        corners[offsets[fast]]=starts[fast,None]+[3,0,1]
        corners[offsets[fast]+1]=starts[fast,None]+[1,2,3]
        slow_quads=quads[~convex]
    else: slow_quads=[]
    for face in list(slow_quads)+list(np.flatnonzero(counts>4)):
        start=starts[face];face_points=points[indices[start:start+counts[face]]]
        try: tris=triangulate(face_points.tolist())
        except Exception as error: importer.warn(str(error)+' at '+str(mesh.GetPath()));continue
        corners[offsets[face]:offsets[face]+len(tris)]=np.asarray(tris)+start
    holes=np.asarray(mesh.GetHoleIndicesAttr().Get(importer.time) or [],dtype=np.int64)
    valid=(corners[:,0]>=0)&~np.isin(triangle_faces,holes)
    corners=corners[valid];triangle_faces=triangle_faces[valid]
    matrix=np.asarray(world,dtype=np.float64)
    if (world.GetDeterminant()<0)!=(str(mesh.GetOrientationAttr().Get(importer.time))=='leftHanded'): corners=corners[:,[0,2,1]]
    def convert(values,direction=False):
        if importer.up=='Z':values=values[:,[0,2,1]]*np.array([1,1,-1])
        return values if direction else values*importer.meters
    transformed=convert(points@matrix[:3,:3]+matrix[3,:3])
    normal_values,normal_interp=importer.primvar(mesh,'normals')
    if normal_values is None:normal_values=mesh.GetNormalsAttr().Get(importer.time);normal_interp=str(mesh.GetNormalsInterpolation())
    scheme=str(mesh.GetSubdivisionSchemeAttr().Get(importer.time))
    if normal_values is None and scheme not in ('none','bilinear'):
        normal_values=np.zeros_like(points)
        corner_indices=np.arange(len(indices));face_ids=np.repeat(np.arange(len(counts)),counts)
        a=np.repeat(starts,counts);b=np.repeat(starts+counts,counts)
        previous=np.where(corner_indices==a,b-1,corner_indices-1);following=np.where(corner_indices==b-1,a,corner_indices+1)
        left=normalized(points[indices[previous]]-points[indices]);right=normalized(points[indices[following]]-points[indices])
        weighted=normalized(np.cross(right,left))*np.arccos(np.clip((left*right).sum(axis=1),-1,1))[:,None]
        weighted[np.isin(face_ids,holes)]=0
        np.add.at(normal_values,indices,weighted);normal_values=normalized(normal_values);normal_interp='vertex'
    if scheme not in ('none','bilinear'):importer.warn('Subdivision control cages are rendered with smooth normals, not limit-surface tessellation: '+str(mesh.GetPath()))
    if normal_values is not None:
        try: normal_matrix=np.linalg.inv(matrix[:3,:3]).T
        except np.linalg.LinAlgError:
            # Flattened meshes may still have valid faces; derive their normals below.
            normal_values=None
        else: normal_values=normalized(convert(np.asarray(normal_values,dtype=np.float64)@normal_matrix,True))
    names=importer.texture_uv_names or ['st'];uvs=[importer.primvar(mesh,name) for name in names[:2]]
    while len(uvs)<2:uvs.append(uvs[0] if uvs else (None,''))
    uvs=[(None if values is None else np.asarray(values),interp) for values,interp in uvs]
    materials=np.full(len(counts),binding,dtype=np.uint32)
    for face,material in face_materials.items():
        if face<0 or face>=len(counts):raise ValueError('Material subset index exceeds USD face count')
        materials[face]=material
    def sample(values,interpolation,face,vertex,corner):
        if values is None or len(values)==0:return None
        selection={'constant':np.zeros_like(vertex),'uniform':np.broadcast_to(face[:,None],vertex.shape),'vertex':vertex,'varying':vertex,'faceVarying':corner}.get(interpolation,vertex)
        if selection.size and selection.max()>=len(values):raise ValueError('Primvar index exceeds authored data')
        return values[selection]
    dtype=np.dtype([('values','<f4',(30,)),('material','<u4')]);assert dtype.itemsize==124
    total=0
    for start in range(0,len(corners),65536):
        corner=corners[start:start+65536];face=triangle_faces[start:start+65536];vertex=indices[corner]
        position=transformed[vertex];geometric=normalized(np.cross(position[:,1]-position[:,0],position[:,2]-position[:,0]));keep=(geometric**2).sum(axis=1)>=0.5
        normal=sample(normal_values,normal_interp,face,vertex,corner)
        if normal is None:normal=np.broadcast_to(geometric[:,None,:],position.shape)
        records=np.empty(len(corner),dtype=dtype);values=records['values']
        values[:,:9]=position.reshape(-1,9);values[:,9:18]=normal.reshape(-1,9)
        for slot,(data,interp) in enumerate(uvs):
            uv=sample(data,interp,face,vertex,corner)
            values[:,18+slot*6:24+slot*6]=0 if uv is None else uv.reshape(-1,6)
        records['material']=materials[face]
        if not np.isfinite(values).all():raise ValueError('Non-finite mesh data at '+str(mesh.GetPath()))
        importer.file.write(records[keep].tobytes());total+=int(keep.sum())
    return total
