// Portable integrator using the shared, build-generated OpenPBR reference BSDF.
// Host layout and regression tests live in gpu/mod.rs. No vendor extensions.
struct Parameters {
    resolution:vec4u, tile:vec4u, scene:vec4u,
    camera:vec4f, camera_target:vec4f, pan:vec4f, light:vec4f, key_direction:vec4f, fill_direction:vec4f, key_color:vec4f, fill_color:vec4f, rim_direction:vec4f, rim_color:vec4f, background:vec4f,
    environment:vec4f, environment_size:vec4u, atmosphere:vec2f, shader_style:u32, toon_shadow_ambient:f32, shader_ramp:vec4f, paint_shadows:vec4f, paint_highlights:vec4f, paint_weights:array<vec4f,2>, optics:vec4f, environment_axes:array<vec4f,3>,
    photon_state:vec4u, photon_settings:vec4f, photon_guide:vec4f,
    lobe_depth:vec4u, transport:vec4f, reconstruction:vec4f, volume:vec4f, sampling:vec4u,
    dispatch:vec4u, adaptive:vec4f,
}
struct Triangle {p0:vec4f,p1:vec4f,p2:vec4f,n0:vec4f,n1:vec4f,n2:vec4f,uv0:vec4f,uv1:vec4f,uv2:vec4f}
// Binned-SAH BVH in child pairs: a branch (count 0) has children first and first+1; a leaf stores a triangle range.
struct Node {low:vec3f,first:u32,high:vec3f,count:u32}
struct Map {info:vec4u,transform:vec4f}
struct Material {reference:array<vec4f,21>,base:vec4f,surface:vec4f,normal:vec4f,emission:vec4f,specular:vec4f,physical:vec4f,transmission:vec4f,volume:vec4f,coat:vec4f,coat_color:vec4f,fuzz:vec4f,fuzz_color:vec4f,subsurface:vec4f,subsurface_color:vec4f,optical:vec4f,scatter:vec4f,surface_tangent:vec4f,coat_normal:vec4f,coat_tangent:vec4f,photon:vec4u,paint:vec4f,maps:array<Map,42>}
struct EnvironmentCell {cdf:f32,pdf:f32}
@group(0) @binding(7) var<storage,read> environment_cdf:array<EnvironmentCell>;
struct Emitter {triangle:u32,cdf:f32,area_pdf:f32,padding:f32}
@group(0) @binding(6) var<storage,read> emitters:array<Emitter>;
@group(0) @binding(0) var<uniform> params:Parameters;
@group(0) @binding(1) var<storage,read> triangles:array<Triangle>;
@group(0) @binding(2) var<storage,read> nodes:array<Node>;
@group(0) @binding(3) var<storage,read> materials:array<Material>;
@group(0) @binding(4) var<storage,read> images:array<u32>;
struct FilmPixel {beauty:vec4f, transmission:vec4f, base_moments:vec4f}
@group(0) @binding(5) var<storage,read_write> film:array<FilmPixel>;
// Missing inputs invalidate the whole invocation, including camera coverage.
var<private> page_fault:u32;
// Match the page sizes and LUT length in gpu/paging.rs.
const TEXTURE_DECODE_START:u32 = 70688u;
const PAGE_TABLE_START:u32 = 70944u;
const TRIANGLES_PER_PAGE:u32 = 1024u;
const WORDS_PER_PAGE:u32 = 32768u;
fn page_slot(entry:u32)->u32 {
    let slot=u32(beaver_openpbr_luts.data[entry].x);
    if slot==0u && page_fault==0u { page_fault=entry-PAGE_TABLE_START+1u; }
    return slot;
}
fn triangle_at(index:u32)->Triangle {
    if params.sampling.z==0u { return triangles[index]; }
    let slot=page_slot(PAGE_TABLE_START+index/TRIANGLES_PER_PAGE);
    if slot==0u { return Triangle(); }
    return triangles[(slot-1u)*TRIANGLES_PER_PAGE+index%TRIANGLES_PER_PAGE];
}
fn image_word(index:u32)->u32 {
    if params.sampling.z==0u { return images[index]; }
    let slot=page_slot(params.sampling.z+index/WORDS_PER_PAGE);
    if slot==0u { return 0u; }
    return images[(slot-1u)*WORDS_PER_PAGE+index%WORDS_PER_PAGE];
}
const PI:f32=3.141592653589793;
const TAU:f32=6.283185307179586;
const MISS:u32=0xffffffffu;
struct Ray {origin:vec3f,direction:vec3f}
struct Hit {distance:f32,index:u32,bary:vec3f}
struct Surface {position:vec3f,normal:vec3f,geometric:vec3f,base:vec3f,metal:f32,rough:f32,emission:vec3f,specular:vec3f,grazing:vec3f,transmission:f32,glass_rough:f32,tint:vec3f,absorption:vec3f,ior:f32,thin:u32,coat:f32,coat_rough:f32,coat_ior:f32,coat_color:vec3f,front:u32,fuzz:f32,fuzz_color:vec3f,fuzz_rough:f32,diffuse_weight:f32,subsurface_weight:f32,subsurface_color:vec3f,subsurface_radius:vec3f,anisotropy:f32,tangent:vec3f,diffuse_roughness:f32,coat_anisotropy:f32,coat_darkening:f32,film:vec3f,dispersion:f32,subsurface_anisotropy:f32,scattering:vec3f,scattering_anisotropy:f32,coat_normal:vec3f,coat_tangent:vec3f,reference:BeaverOpenPbrInputs,prepared:OpenPBR_PreparedBsdf}
struct Evaluation {value:vec3f,pdf:f32}
struct Scatter {direction:vec3f,weight:vec3f,pdf:f32,valid:u32,delta:u32,transmitted:u32,glossy:u32}
fn unit(v:vec3f)->vec3f {return v/max(length(v),1e-12);}
fn random(state:ptr<function,u32>)->f32 {
    *state=(*state)*747796405u+2891336453u;
    let word=(((*state)>>(((*state)>>28u)+4u))^(*state))*277803737u;
    return (f32(((word>>22u)^word)>>9u)+0.5)/8388608.0;
}
fn pixel_hash(value: u32) -> u32 {
    let a = (value ^ (value >> 16u)) * 0x7feb352du;
    let b = (a ^ (a >> 15u)) * 0x846ca68bu;
    return b ^ (b >> 16u);
}
// Digitally shifted Sobol offsets. Match pathtrace/pixel_sampling.rs.
fn pixel_jitter(pixel: u32, sample: u32, frame_seed: u32) -> vec2f {
    let x = reverseBits(sample);
    var y = x;
    y ^= (y & 0x55555555u) << 1u;
    y ^= (y & 0x33333333u) << 2u;
    y ^= (y & 0x0f0f0f0fu) << 4u;
    y ^= (y & 0x00ff00ffu) << 8u;
    y ^= y << 16u;
    let seed = pixel ^ (frame_seed * 0x9e3779b9u);
    let bits = vec2u(x ^ pixel_hash(seed ^ 0xa511e9b3u), y ^ pixel_hash(seed ^ 0x63d83595u));
    return (vec2f(bits >> vec2u(9u)) + 0.5) / 8388608.0;
}
fn unrotate(local:vec3f)->vec3f {
    let sr=sin(params.light.w);let cr=cos(params.light.w);
    let v=vec3f(cr*local.x-sr*local.y,sr*local.x+cr*local.y,local.z);
    let sy=sin(params.camera.x);let cy=cos(params.camera.x);let sp=sin(params.camera.y);let cp=cos(params.camera.y);
    let y=cp*v.y+sp*v.z;let z=-sp*v.y+cp*v.z;return vec3f(cy*v.x+sy*z,y,-sy*v.x+cy*z);
}
fn studio_direction(local: vec3f, radius: f32, rng: ptr<function, u32>) -> vec3f {
    let world = unrotate(local);
    if radius <= 0.0 { return world; }
    let reference = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(world.y) > 0.9);
    let tangent = unit(cross(reference, world));
    let bitangent = cross(world, tangent);
    let angle = TAU * random(rng);
    let r = radius * sqrt(random(rng));
    return unit(world + r * (cos(angle) * tangent + sin(angle) * bitangent));
}
fn pixel_at(offset:u32,size:vec2u,p:vec2i,wrap_v:bool,format:u32)->vec4f {
    let w=i32(size.x);let h=i32(size.y);let x=((p.x%w)+w)%w;
    var y=clamp(p.y,0,h-1);if wrap_v {y=((p.y%h)+h)%h;}
    let index=u32(y)*size.x+u32(x);
    if format!=0u {
        if format>=3u {
            let byte=(image_word(offset+index/4u)>>((index%4u)*8u))&255u;
            let decoded=beaver_openpbr_luts.data[TEXTURE_DECODE_START+byte];
            return vec4f(vec3f(select(decoded.x,decoded.y,format==4u)),1.0);
        }
        let packed=image_word(offset+index);
        let bytes=(vec4u(packed)>>vec4u(0u,8u,16u,24u))&vec4u(255u);
        let channel=select(0u,1u,format==2u);
        return vec4f(beaver_openpbr_luts.data[TEXTURE_DECODE_START+bytes.x][channel],
            beaver_openpbr_luts.data[TEXTURE_DECODE_START+bytes.y][channel],
            beaver_openpbr_luts.data[TEXTURE_DECODE_START+bytes.z][channel],
            beaver_openpbr_luts.data[TEXTURE_DECODE_START+bytes.w].x);
    }
    let packed=vec2u(image_word(offset+2u*index),image_word(offset+2u*index+1u));
    // Upload clamps to nonnegative finite half-floats. Expand them without
    // requiring a native half-float shader capability on downlevel adapters.
    let bits=vec4u(packed.x,packed.x>>16u,packed.y,packed.y>>16u)&vec4u(32767u);
    let normals=bitcast<vec4f>((bits<<vec4u(13u))+vec4u(0x38000000u));
    return select(vec4f(bits)*0.000000059604644775390625,normals,bits>=vec4u(1024u));
}
fn bilinear(offset:u32,size:vec2u,uv:vec2f,wrap_v:bool,format:u32)->vec4f {
    var v=clamp(uv.y,0.0,1.0);if wrap_v {v=fract(uv.y);}
    let p=vec2f(fract(uv.x),v)*vec2f(size)-0.5;let f=fract(p);let q=vec2i(floor(p));
    let a=pixel_at(offset,size,q,wrap_v,format);let b=pixel_at(offset,size,q+vec2i(1,0),wrap_v,format);
    let c=pixel_at(offset,size,q+vec2i(0,1),wrap_v,format);let d=pixel_at(offset,size,q+vec2i(1,1),wrap_v,format);
    return mix(mix(a,b,f.x),mix(c,d,f.x),f.y);
}
fn sample_map(map:Map,uv:vec4f)->vec3f {
    if map.info.y==0u||map.info.z==0u{return vec3f(1.0);}
    var st=uv.xy;if ((map.info.w>>8u)&1u)==1u {st=uv.zw;}
    st=st*map.transform.xy+map.transform.zw;
    st.y=1.0-st.y;
    if (map.info.w & 512u) != 0u {
        let edge = 0.5 / vec2f(map.info.yz);
        st = clamp(st, edge, 1.0-edge);
    }
    let pixel=bilinear(map.info.x,map.info.yz,st,true,map.info.w>>11u);
    let channel=map.info.w&255u;
    let alpha=select(1.0,max(pixel.a,1e-10),(map.info.w&1024u)!=0u&&channel!=3u);
    if channel==4u {return pixel.rgb/alpha;}
    return vec3f(pixel[channel]/alpha);
}
fn uv_at(t:Triangle,b:vec3f)->vec4f {return t.uv0*b.x+t.uv1*b.y+t.uv2*b.z;}
// Distance at which the ray enters the padded node box within limit, or NO_ENTRY.
const NO_ENTRY:f32=3.0e38;
fn box_entry(node:Node,origin:vec3f,inverse:vec3f,parallel:vec3<bool>,limit:f32)->f32 {
    let low=node.low-vec3f(1e-6);
    let high=node.high+vec3f(1e-6);
    if any(parallel & ((origin<low) | (origin>high))) {return NO_ENTRY;}
    let a=(low-origin)*inverse;
    let b=(high-origin)*inverse;
    let entry=select(min(a,b),vec3f(-1e30),parallel);
    let exit=select(max(a,b),vec3f(1e30),parallel);
    let near=max(0.00001,max(entry.x,max(entry.y,entry.z)));
    let far=min(limit,min(exit.x,min(exit.y,exit.z)));
    return select(NO_ENTRY,near,near<=far);
}
fn triangle_hit(t:Triangle,index:u32,ray:Ray,limit:f32)->Hit {
    let e1=t.p1.xyz-t.p0.xyz;let e2=t.p2.xyz-t.p0.xyz;let p=cross(ray.direction,e2);let det=dot(e1,p);
    var miss=Hit(limit,MISS,vec3f(0.0));if abs(det)<1e-10 {return miss;}
    let inv=1.0/det;let offset=ray.origin-t.p0.xyz;let u=dot(offset,p)*inv;if u<0.0||u>1.0{return miss;}
    let q=cross(offset,e1);let v=dot(ray.direction,q)*inv;if v<0.0||u+v>1.0{return miss;}
    let distance=dot(e2,q)*inv;if distance<=0.00001||distance>=limit{return miss;}
    return Hit(distance,index,vec3f(1.0-u-v,u,v));
}
// Whether a ray stops at a triangle hit closer than any accepted so far:
// cutouts, fractional presence, plates, finite USD lights and stochastic
// alpha/translucent shadows. Shared by the software BVH and hardware ray
// queries (hardware_traversal.wgsl).
// presence samples fractional opacity stochastically; queries without it cut out at half.
fn accept_hit(t:Triangle,index:u32,candidate:Hit,primary:bool,shadow:bool,plates:bool,presence:bool,target_index:u32,rng:ptr<function,u32>)->bool {
    // Solid materials stop rays without reading their maps
    // (GpuMaterial::traversal_flags). The general test below reaches
    // the same decision but also draws an unused random number,
    // because Naga evaluates both operands of ||.
    let material=u32(t.p0.w);
    let flags=materials[material].photon.y;
    if (flags&1u)!=0u && (!shadow || index==target_index || params.reconstruction.y<=0.5
        || params.reconstruction.w>0.5 || (flags&2u)!=0u) {return true;}
    let m=materials[material];let opacity=m.surface.y*sample_map(m.maps[4],uv_at(t,candidate.bary)).x;
    let plate = m.physical.z == 2.0;
    // Finite USD lights do not cast shadows from other lights.
    if (m.physical.z == 1.0 && (primary || (shadow && index!=target_index))) || (plate && !plates) {return false;}
    var opaque=opacity>=0.5;
    if shadow && index==target_index {
        // Emitter samples weight their emission by presence instead.
        opaque=opacity>0.0;
    } else if plate || (presence && !shadow) {
        // OpenPBR opacity is fractional presence, which the reference
        // BSDF leaves to the renderer: traced paths pass through stochastically.
        opaque = opacity >= 1.0 || (opacity > 0.0 && random(rng) < opacity);
    } else if shadow && params.reconstruction.y>0.5 {
        // Translucent shadows weight transmission explicitly.
        var transmission=0.0;
        if params.reconstruction.w<=0.5 {
            let uv=uv_at(t,candidate.bary);
            let metal=clamp(m.base.w*sample_map(m.maps[1],uv).x,0.0,1.0);
            transmission=clamp(m.transmission.x*sample_map(m.maps[11],uv).x,0.0,1.0)*(1.0-metal);
        }
        let blocking=clamp(opacity,0.0,1.0)*(1.0-transmission);
        opaque=blocking>=1.0 || (blocking>0.0 && random(rng)<blocking);
    }
    return opaque;
}
// BEGIN SOFTWARE TRAVERSAL
// Ordered traversal of the binned-SAH BVH (pathtrace/bvh.rs): children are
// stored in pairs, the nearer child is visited first, and a deferred child is
// skipped once a closer hit is accepted. Leaves are at most 60 deep (bvh.rs
// MAX_DEPTH), so 64 deferred entries suffice.
fn closest_hit(ray:Ray,primary:bool,shadow:bool,plates:bool,presence:bool,target_index:u32,rng:ptr<function,u32>)->Hit {
    var closest=Hit(1e30,MISS,vec3f(0.0));
    if params.scene.y==0u {return closest;}
    let parallel=abs(ray.direction)<vec3f(1e-12);
    let inverse=1.0/select(ray.direction,vec3f(1.0),parallel);
    var node=nodes[0];
    if box_entry(node,ray.origin,inverse,parallel,closest.distance)>=NO_ENTRY {return closest;}
    var stack:array<u32,64>;
    var deferred=0u;
    loop {
        if page_fault!=0u {break;}
        var descend=false;
        if node.count!=0u {
            for(var i=0u;i<node.count;i++) {
                let index=node.first+i;let t=triangle_at(index);
                if page_fault!=0u {break;}
                let candidate=triangle_hit(t,index,ray,closest.distance);
                if candidate.index!=MISS {
                    if accept_hit(t,index,candidate,primary,shadow,plates,presence,target_index,rng) {closest=candidate;}
                }
            }
        } else {
            let a=nodes[node.first];let b=nodes[node.first+1u];
            let near_a=box_entry(a,ray.origin,inverse,parallel,closest.distance);
            let near_b=box_entry(b,ray.origin,inverse,parallel,closest.distance);
            if min(near_a,near_b)<NO_ENTRY {
                if near_a<=near_b {
                    if near_b<NO_ENTRY && deferred<64u {stack[deferred]=node.first+1u;deferred++;}
                    node=a;
                } else {
                    if near_a<NO_ENTRY && deferred<64u {stack[deferred]=node.first;deferred++;}
                    node=b;
                }
                descend=true;
            }
        }
        if descend {continue;}
        var resumed=false;
        while deferred>0u {
            deferred--;
            let next=nodes[stack[deferred]];
            if box_entry(next,ray.origin,inverse,parallel,closest.distance)<NO_ENTRY {node=next;resumed=true;break;}
        }
        if !resumed {break;}
    }
    return closest;
}
// END SOFTWARE TRAVERSAL
fn hit_camera(ray:Ray,primary:bool)->Hit {
    var unused_rng=0u;
    return closest_hit(ray,primary,false,false,false,MISS,&unused_rng);
}
fn shadow_hit(ray:Ray,primary:bool,target_index:u32,rng:ptr<function,u32>)->Hit {
    return closest_hit(ray,primary,true,false,false,target_index,rng);
}
fn hit(ray:Ray)->Hit {return hit_camera(ray,false);}
fn scatter_hit(ray:Ray,rng:ptr<function,u32>)->Hit {return closest_hit(ray,false,false,false,true,MISS,rng);}
fn paint_linear(packed: f32) -> vec3f {
    let rgb = u32(packed);
    let value = vec3f(f32((rgb >> 16u) & 255u), f32((rgb >> 8u) & 255u), f32(rgb & 255u)) / 255.0;
    return select(pow((value + 0.055) / 1.055, vec3f(2.4)), value / 12.92, value <= vec3f(0.04045));
}
fn surface_vector(t:Triangle,binding:Map,uv:vec4f,mesh_normal:vec3f,authored:vec4f,normal_map:bool,fallback:vec3f)->vec3f {
    if authored.w==0.0 {return fallback;}
    if binding.info.x==MISS {return unit(authored.xyz);}
    var a=t.uv0.xy;var b=t.uv1.xy;var c=t.uv2.xy;
    if ((binding.info.w>>8u)&1u)==1u {a=t.uv0.zw;b=t.uv1.zw;c=t.uv2.zw;}
    let u=b-a;let v=c-a;let det=u.x*v.y-v.x*u.y;
    if abs(det)<=1e-8 {return fallback;}
    let p=t.p1.xyz-t.p0.xyz;let q=t.p2.xyz-t.p0.xyz;
    let axis=(p*v.y-q*u.y)/det;
    let tangent=unit(axis-mesh_normal*dot(axis,mesh_normal));
    var bitangent=cross(mesh_normal,tangent);
    if dot(bitangent,(q*u.x-p*v.x)/det)<0.0 {bitangent=-bitangent;}
    let tex=authored.xyz*sample_map(binding,uv);
    let value=select(tex,2.0*tex-1.0,normal_map);
    return unit(tangent*value.x+bitangent*value.y+mesh_normal*value.z);
}
fn surface(h:Hit,ray:Ray)->Surface {
    let t=triangle_at(h.index);let m=materials[u32(t.p0.w)];let uv=uv_at(t,h.bary);
    let x=sample_maps(m,uv);
    let base_weight=clamp(m.physical.y*x.base_weight,0.0,1.0);
    var paint = vec3f(1.0);
    if (u32(t.p2.w) & 1u) == 1u {
        paint = paint_linear(t.n0.w)*h.bary.x + paint_linear(t.n1.w)*h.bary.y + paint_linear(t.n2.w)*h.bary.z;
    }
    let base=clamp(m.base.xyz*x.base_color*paint*base_weight,vec3f(0.0),vec3f(1.0));
    let metal=clamp(m.base.w*x.metalness,0.0,1.0);
    var glass_rough=clamp(m.surface.x*x.roughness,0.001,1.0);
    var rough=max(glass_rough,0.05);
    let dp1=t.p1.xyz-t.p0.xyz;let dp2=t.p2.xyz-t.p0.xyz;
    var geometric=unit(cross(dp1,dp2));let front=dot(geometric,ray.direction)<0.0;if dot(geometric,ray.direction)>0.0 {geometric=-geometric;}
    var normal=unit(t.n0.xyz*h.bary.x+t.n1.xyz*h.bary.y+t.n2.xyz*h.bary.z);
    if dot(normal,geometric)<0.0 {normal=-normal;}if dot(normal,geometric)<0.1 {normal=geometric;}
    let mesh_normal=normal;
    if m.surface.z>0.5 {
        var a=t.uv0.xy;var b=t.uv1.xy;var c=t.uv2.xy;
        if ((m.maps[3].info.w>>8u)&1u)==1u {a=t.uv0.zw;b=t.uv1.zw;c=t.uv2.zw;}
        let u=b-a;let v=c-a;let det=u.x*v.y-v.x*u.y;
        if abs(det)>1e-8 {
            let tangent=(dp1*v.y-dp2*u.y)/det;let bitangent=(dp2*u.x-dp1*v.x)/det;
            let tangent_n=unit(tangent-normal*dot(tangent,normal));var bt=cross(normal,tangent_n);if dot(bt,bitangent)<0.0{bt=-bt;}
            let value=sample_map(m.maps[3],uv)*m.normal.xyz*2.0-1.0;
            let normal_length=length(value);let variance=max(1.0-normal_length,0.0)/max(normal_length,0.05);rough=sqrt(sqrt(min(pow(rough,4.0)+variance,1.0)));glass_rough=sqrt(sqrt(min(pow(glass_rough,4.0)+variance,1.0)));
            normal=unit(tangent_n*value.x+bt*value.y+normal*value.z);if dot(normal,geometric)<0.1{normal=geometric;}
        }
    }
    if m.surface.z<=0.5 && m.physical.w>0.5 && dot(unit(m.normal.xyz),geometric)>0.1 {normal=unit(m.normal.xyz);}
    if dot(normal,-ray.direction)<=0.0{normal=geometric;}
    let ior=max(m.physical.x*x.ior,0.0001);
    let weight=max(m.specular.w*x.specular_weight,0.0);
    let reflection=clamp(pow((ior-1.0)/(ior+1.0),2.0)*weight,0.0,0.9999);
    let tint=clamp(m.specular.xyz*x.specular_color,vec3f(0.0),vec3f(1.0));
    let grazing=select(vec3f(0.0),tint,reflection>0.0);
    var emission=m.emission.xyz*x.emission_color*max(m.emission.w*x.emission_luminance,0.0);
    if m.physical.z>0.5 && !front {emission=vec3f(0.0);}
    let transmission=clamp(m.transmission.x*x.transmission,0.0,1.0)*(1.0-metal);
    let depth=max(0.0,m.transmission.y*x.transmission_depth);let thin=m.transmission.z>0.5;
    let color=clamp(m.volume.xyz*x.transmission_color,vec3f(0.000001),vec3f(1.0));var absorption=vec3f(0.0);var transmission_tint=color;
    if depth>0.0 && !thin {absorption=-log(color)/depth;transmission_tint=vec3f(1.0);}
    let subsurface_weight=clamp(m.subsurface_color.w*x.subsurface,0.0,1.0);
    var subsurface_color=vec3f(0.0);
    var subsurface_radius=vec3f(0.0);
    if subsurface_weight>0.0 {
        subsurface_color=clamp(m.subsurface_color.xyz*x.subsurface_color,vec3f(0.0),vec3f(1.0))*base_weight;
        subsurface_radius=clamp(m.subsurface.xyz*x.subsurface_radius_scale,vec3f(0.0),vec3f(1.0))
            *max(0.0,m.subsurface.w*x.subsurface_radius);
    }
    let anisotropy=clamp(m.surface.w*x.anisotropy,0.0,1.0);
    var tangent=vec3f(0.0);
    let coat_anisotropy=clamp(m.coat.z*x.coat_anisotropy,0.0,1.0);
    if anisotropy>0.0 || coat_anisotropy>0.0 {
        let u=t.uv1.xy-t.uv0.xy;let v=t.uv2.xy-t.uv0.xy;
        let det=u.x*v.y-v.x*u.y;
        if abs(det)>1e-8 {
            let direction=(dp1*v.y-dp2*u.y)/det;
            tangent=direction;
        }
    }
    if anisotropy>0.0 || coat_anisotropy>0.0 {
        tangent=surface_vector(t,m.maps[37],uv,mesh_normal,m.surface_tangent,false,tangent);
    }
    let candidate=surface_vector(t,m.maps[38],uv,mesh_normal,m.coat_normal,true,vec3f(0.0));
    let coat_normal=select(vec3f(0.0),candidate,dot(candidate,geometric)>0.1 && dot(candidate,ray.direction)<0.0);
    let coat_tangent=surface_vector(t,m.maps[39],uv,mesh_normal,m.coat_tangent,false,tangent);
    let outward=select(-1.0,1.0,front);
    let reference=reference_from(m,x,normal*outward,tangent,select(normal,coat_normal,dot(coat_normal,coat_normal)>0.5)*outward,coat_tangent,-ray.direction,paint);
    var result=Surface(ray.origin+ray.direction*h.distance,normal,geometric,base,metal,rough,emission,tint*reflection,grazing,
        transmission,glass_rough,transmission_tint,absorption,ior,select(0u,1u,thin),
        clamp(m.volume.w*x.coat,0.0,1.0),clamp(m.coat.y*x.coat_roughness,0.03,1.0),max(1.0001,m.coat.x*x.coat_ior),m.coat_color.xyz*x.coat_color,select(0u,1u,front),clamp(m.fuzz.x*x.fuzz,0.0,1.0),clamp(m.fuzz_color.xyz*x.fuzz_color,vec3f(0.0),vec3f(1.0)),clamp(m.fuzz.y*x.fuzz_roughness,0.0,1.0),
        1.0,subsurface_weight,subsurface_color,subsurface_radius,anisotropy,tangent,
        clamp(m.fuzz.z*x.diffuse_roughness,0.0,1.0),coat_anisotropy,
        clamp(m.coat.w*x.coat_darkening,0.0,1.0),
        vec3f(clamp(m.optical.x*x.film_weight,0.0,1.0),
            max(0.0,m.optical.y*x.film_thickness),
            max(1.0,m.optical.z*x.film_ior)),
        clamp(m.optical.w*x.dispersion_scale,0.0,1.0)*(ior-1.0)/max(1.0,m.normal.w*x.abbe),
        clamp(m.fuzz.w*x.subsurface_anisotropy,-0.95,0.95),
        select(vec3f(0.0),max(vec3f(0.0),m.scatter.xyz*x.scatter)/max(1e-20,depth),depth>0.0 && !thin),
        clamp(m.scatter.w*x.scatter_anisotropy,-0.95,0.95),coat_normal,coat_tangent,reference,OpenPBR_PreparedBsdf());
    result.subsurface_weight=0.0;
    return result;
}

// Material map values at one shading point. Each bound map is sampled once and
// shared by the reference BSDF inputs and the integrator's surface fields.
struct MapSamples {
    base_color:vec3f, metalness:f32, roughness:f32, opacity:f32, base_weight:f32,
    specular_weight:f32, specular_color:vec3f, ior:f32, emission_color:vec3f, emission_luminance:f32,
    transmission:f32, transmission_color:vec3f, transmission_depth:f32,
    coat:f32, coat_roughness:f32, coat_ior:f32, coat_color:vec3f,
    fuzz:f32, fuzz_color:vec3f, fuzz_roughness:f32,
    subsurface:f32, subsurface_color:vec3f, subsurface_radius:f32, subsurface_radius_scale:vec3f,
    anisotropy:f32, diffuse_roughness:f32, coat_anisotropy:f32, coat_darkening:f32,
    film_weight:f32, film_thickness:f32, film_ior:f32, dispersion_scale:f32, abbe:f32,
    subsurface_anisotropy:f32, scatter:vec3f, scatter_anisotropy:f32,
}
// Slots follow assets::SURFACE_MAPS. Normal, tangent and paint-mask maps are
// sampled where their frames are built.
fn sample_maps(m:Material,uv:vec4f)->MapSamples {
    var x:MapSamples;
    x.base_color=sample_map(m.maps[0],uv);x.metalness=sample_map(m.maps[1],uv).x;
    x.roughness=sample_map(m.maps[2],uv).x;x.opacity=sample_map(m.maps[4],uv).x;
    x.base_weight=sample_map(m.maps[5],uv).x;x.specular_weight=sample_map(m.maps[6],uv).x;
    x.specular_color=sample_map(m.maps[7],uv);x.ior=sample_map(m.maps[8],uv).x;
    x.emission_color=sample_map(m.maps[9],uv);x.emission_luminance=sample_map(m.maps[10],uv).x;
    x.transmission=sample_map(m.maps[11],uv).x;x.transmission_color=sample_map(m.maps[12],uv);
    x.transmission_depth=sample_map(m.maps[13],uv).x;x.coat=sample_map(m.maps[14],uv).x;
    x.coat_roughness=sample_map(m.maps[15],uv).x;x.coat_ior=sample_map(m.maps[16],uv).x;
    x.coat_color=sample_map(m.maps[17],uv);x.fuzz=sample_map(m.maps[18],uv).x;
    x.fuzz_color=sample_map(m.maps[19],uv);x.fuzz_roughness=sample_map(m.maps[20],uv).x;
    x.subsurface=sample_map(m.maps[21],uv).x;x.subsurface_color=sample_map(m.maps[22],uv);
    x.subsurface_radius=sample_map(m.maps[23],uv).x;x.subsurface_radius_scale=sample_map(m.maps[24],uv);
    x.anisotropy=sample_map(m.maps[25],uv).x;x.diffuse_roughness=sample_map(m.maps[26],uv).x;
    x.coat_anisotropy=sample_map(m.maps[27],uv).x;x.coat_darkening=sample_map(m.maps[28],uv).x;
    x.film_weight=sample_map(m.maps[29],uv).x;x.film_thickness=sample_map(m.maps[30],uv).x;
    x.film_ior=sample_map(m.maps[31],uv).x;x.dispersion_scale=sample_map(m.maps[32],uv).x;
    x.abbe=sample_map(m.maps[33],uv).x;x.subsurface_anisotropy=sample_map(m.maps[34],uv).x;
    x.scatter=sample_map(m.maps[35],uv);x.scatter_anisotropy=sample_map(m.maps[36],uv).x;
    return x;
}
fn reference_at(m:Material,uv:vec4f,n:vec3f,t:vec3f,cn:vec3f,ct:vec3f,wo:vec3f,paint:vec3f)->BeaverOpenPbrInputs {
    return reference_from(m,sample_maps(m,uv),n,t,cn,ct,wo,paint);
}
fn reference_from(m:Material,x:MapSamples,n:vec3f,t:vec3f,cn:vec3f,ct:vec3f,wo:vec3f,paint:vec3f)->BeaverOpenPbrInputs {
    var a=BeaverOpenPbrInputs(m.reference);
    a.p[0]*=vec4f(x.base_color*paint,x.base_weight);
    a.p[1]*=vec4f(x.metalness,x.diffuse_roughness,x.roughness,x.anisotropy);
    a.p[2]*=vec4f(x.specular_color,x.specular_weight);
    a.p[3]*=vec4f(x.ior,x.transmission,1.0,x.opacity);
    a.p[4]*=vec4f(x.transmission_color,x.transmission_depth);
    a.p[5]*=vec4f(x.scatter,x.scatter_anisotropy);
    a.p[6]*=vec4f(x.subsurface_color,x.subsurface);
    a.p[7]*=vec4f(x.subsurface_radius_scale,x.subsurface_radius);
    a.p[8]*=vec4f(x.subsurface_anisotropy,x.dispersion_scale,x.abbe,1.0);
    a.p[9]*=vec4f(x.coat_color,x.coat);
    a.p[10]*=vec4f(x.coat_roughness,x.coat_anisotropy,x.coat_ior,x.coat_darkening);
    a.p[11]*=vec4f(x.fuzz_color,x.fuzz);
    a.p[12]*=vec4f(x.fuzz_roughness,x.film_weight,x.film_thickness,x.film_ior);
    a.p[13]*=vec4f(x.emission_color,x.emission_luminance);
    a.p[14]=vec4f(n,1.0);
    a.p[15]=vec4f(unit(select(basis(n,vec3f(1.0,0.0,0.0)),t-n*dot(t,n),dot(t,t)>1e-12)),a.p[15].w);
    a.p[16]=vec4f(cn,1.0);
    a.p[17]=vec4f(unit(select(basis(cn,vec3f(1.0,0.0,0.0)),ct-cn*dot(ct,cn),dot(ct,ct)>1e-12)),0.0);
    a.p[19]=vec4f(wo,0.0);
    return a;
}
fn environment_local(direction:vec3f)->vec3f {
    return vec3f(dot(direction,params.environment_axes[0].xyz),dot(direction,params.environment_axes[1].xyz),dot(direction,params.environment_axes[2].xyz));
}
fn environment_world(direction:vec3f)->vec3f {
    return params.environment_axes[0].xyz*direction.x+params.environment_axes[1].xyz*direction.y+params.environment_axes[2].xyz*direction.z;
}
// The environment is stored as 32-bit float RGBA, since an HDRI's sun can exceed
// half-float range. Material maps never are, so this fetch stays out of
// pixel_at, which DXC inlines at every texture sample.
fn environment_texel(p:vec2i)->vec3f {
    let size=params.environment_size.xy;let w=i32(size.x);let x=u32(((p.x%w)+w)%w);let y=u32(clamp(p.y,0,i32(size.y)-1));
    let base=params.scene.z+4u*(y*size.x+x);
    return bitcast<vec3f>(vec3u(image_word(base),image_word(base+1u),image_word(base+2u)));
}
// Without an environment image the scene has no environment light.
fn environment(d:vec3f)->vec3f {
    if params.scene.w==0u {return vec3f(0.0);}
    let direction=unit(environment_local(d));let uv=vec2f((atan2(direction.z,direction.x)+params.environment.x)/TAU+0.5,acos(clamp(direction.y,-1.0,1.0))/PI);
    let p=vec2f(fract(uv.x),clamp(uv.y,0.0,1.0))*vec2f(params.environment_size.xy)-0.5;let f=fract(p);let q=vec2i(floor(p));
    let texel=mix(mix(environment_texel(q),environment_texel(q+vec2i(1,0)),f.x),mix(environment_texel(q+vec2i(0,1)),environment_texel(q+vec2i(1,1)),f.x),f.y);
    return texel*params.light.z*params.environment.yzw;
}
struct EnvironmentSample {direction:vec3f,pdf:f32}
fn environment_pdf(d:vec3f)->f32 {
    if params.scene.w==0u {return 0.0;}
    let direction=unit(environment_local(d));let u=fract((atan2(direction.z,direction.x)+params.environment.x)/TAU+0.5);let v=acos(clamp(direction.y,-1.0,1.0))/PI;
    let size=vec2u(params.environment_size.w&65535u,params.environment_size.w>>16u);let x=min(u32(u*f32(size.x)),size.x-1u);let y=min(u32(v*f32(size.y)),size.y-1u);return environment_cdf[y*size.x+x].pdf;
}
fn sample_environment(rng:ptr<function,u32>)->EnvironmentSample {
    if params.scene.w==0u {return EnvironmentSample(vec3f(0.0),0.0);}
    let size=vec2u(params.environment_size.w&65535u,params.environment_size.w>>16u);let choose=random(rng);var low=0u;var high=size.x*size.y;
    while low<high {let middle=(low+high)/2u;if environment_cdf[middle].cdf<=choose {low=middle+1u;}else{high=middle;}}
    let index=min(low,size.x*size.y-1u);let x=index%size.x;let y=index/size.x;let u=random(rng);let v=random(rng);
    let top=cos(PI*f32(y)/f32(size.y));let bottom=cos(PI*f32(y+1u)/f32(size.y));let c=mix(top,bottom,v);let s=sqrt(max(1.0-c*c,0.0));let phi=((f32(x)+u)/f32(size.x)-0.5)*TAU-params.environment.x;
    return EnvironmentSample(environment_world(vec3f(s*cos(phi),c,s*sin(phi))),environment_cdf[index].pdf);
}
fn visible(s:Surface,wi:vec3f,rng:ptr<function,u32>)->bool {
    return shadow_hit(Ray(s.position+s.geometric*select(-params.transport.w,params.transport.w,dot(s.geometric,wi)>0.0),wi),false,MISS,rng).index==MISS;
}
fn frame_tangent(n:vec3f)->vec3f {
    var axis=vec3f(0.0,0.0,1.0);if abs(n.z)>=0.99 {axis=vec3f(0.0,1.0,0.0);}
    return unit(cross(axis,n));
}
fn basis(n:vec3f,v:vec3f)->vec3f {
    let t=frame_tangent(n);return t*v.x+cross(n,t)*v.y+n*v.z;
}
struct Ggx {n:vec3f,t:vec3f,b:vec3f,alpha:vec2f}
fn ggx(s:Surface,rough:f32)->Ggx {
    let projected=s.tangent-s.normal*dot(s.tangent,s.normal);
    var t=frame_tangent(s.normal);
    if s.anisotropy>0.0 && dot(projected,projected)>1e-24 {t=unit(projected); }
    let aspect=1.0-s.anisotropy;
    let x=rough*rough*sqrt(2.0/(1.0+aspect*aspect));
    return Ggx(s.normal,t,cross(s.normal,t),max(vec2f(x,x*aspect),vec2f(1e-6)));
}
fn ggx_local(f:Ggx,v:vec3f)->vec3f {
    return vec3f(dot(v,f.t),dot(v,f.b),dot(v,f.n));
}
fn visible_normal(f:Ggx,wo:vec3f,u:f32,v:f32)->vec3f {
    let local=ggx_local(f,wo);
    let view=unit(vec3f(f.alpha*local.xy,local.z));
    let lensq=view.x*view.x+view.y*view.y;var t1=vec3f(1.0,0.0,0.0);
    if lensq>1e-12 {t1=vec3f(-view.y,view.x,0.0)/sqrt(lensq);}
    let t2=cross(view,t1);let x=sqrt(u)*cos(TAU*v);let blend=0.5*(1.0+view.z);
    let y=(1.0-blend)*sqrt(max(1.0-x*x,0.0))+blend*sqrt(u)*sin(TAU*v);
    let h=t1*x+t2*y+view*sqrt(max(1.0-x*x-y*y,0.0));
    let normal=unit(vec3f(f.alpha*h.xy,max(h.z,0.0)));
    return f.t*normal.x+f.b*normal.y+f.n*normal.z;
}
fn cosine(n:vec3f,u:f32,v:f32)->vec3f {return basis(n,vec3f(sqrt(u)*cos(TAU*v),sqrt(u)*sin(TAU*v),sqrt(1.0-u)));}
fn phase_direction(forward:vec3f,g:f32,u:f32,angle:f32)->vec3f {
    var z=2.0*u-1.0;
    if abs(g)>=1e-4 {
        z=clamp((1.0+g*g-pow((1.0-g*g)/(1.0-g+2.0*g*u),2.0))/(2.0*g),-1.0,1.0);
    }
    let radial=sqrt(max(0.0,1.0-z*z));
    return basis(forward,vec3f(radial*cos(angle),radial*sin(angle),z));
}
struct SubsurfaceExit {position:vec3f,normal:vec3f,geometric:vec3f,valid:bool}
fn outward_normal(t:Triangle)->vec3f {
    let geometric=unit(cross(t.p1.xyz-t.p0.xyz,t.p2.xyz-t.p0.xyz));
    return select(geometric,-geometric,dot(geometric,t.n0.xyz+t.n1.xyz+t.n2.xyz)<0.0);
}
fn subsurface_exit(entry:Surface,entry_triangle:Triangle,radius:f32,rng:ptr<function,u32>)->SubsurfaceExit {
    let local=SubsurfaceExit(entry.position,entry.normal,entry.geometric,true);
    if radius<=0.0001 || entry.thin==1u || dot(entry.geometric,outward_normal(entry_triangle))<=0.0 {return local;}
    let u=random(rng);
    let v=random(rng);
    var ray=Ray(entry.position-entry.geometric*params.transport.w,cosine(-entry.geometric,u,v));
    let invalid=SubsurfaceExit(entry.position,entry.normal,entry.geometric,false);
    for(var step=0u;step<24u;step++) {
        let boundary=hit(ray);
        if boundary.index==MISS {
            if step==0u {return local;}
            return invalid;
        }
        let triangle=triangle_at(boundary.index);
        let outward=outward_normal(triangle);
        if triangle.p0.w!=entry_triangle.p0.w || dot(outward,ray.direction)<=0.0 {
            if step==0u {return local;}
            return invalid;
        }
        let distance=-log(max(1.0-random(rng),1e-7))*radius;
        if boundary.distance<=distance {
            let exit=surface(boundary,ray);
            return SubsurfaceExit(exit.position,-exit.normal,outward,true);
        }
        if random(rng)>=0.94 {break;}
        ray.origin+=ray.direction*distance;
        let sample=random(rng);
        let g=entry.subsurface_anisotropy;
        let azimuth=TAU*random(rng);
        if abs(g)<1e-4 {
            let z=2.0*sample-1.0;
            let radial=sqrt(max(1.0-z*z,0.0));
            ray.direction=vec3f(radial*cos(azimuth),radial*sin(azimuth),z);
        } else {
            let z=clamp((1.0+g*g-pow((1.0-g*g)/(1.0-g+2.0*g*sample),2.0))/(2.0*g),-1.0,1.0);
            let radial=sqrt(max(1.0-z*z,0.0));
            ray.direction=basis(ray.direction,vec3f(radial*cos(azimuth),radial*sin(azimuth),z));
        }
    }
    return invalid;
}
fn probability(metal:f32)->f32 {if metal>=0.999{return 1.0;}return 0.25+metal*0.5;}
fn distribution(f:Ggx,h:vec3f)->f32 {
    let local=ggx_local(f,h);
    let scaled=vec3f(local.xy/f.alpha,local.z);
    let d=dot(scaled,scaled);
    return 1.0/max(PI*f.alpha.x*f.alpha.y*d*d,1e-20);
}
fn masking(f:Ggx,v:vec3f)->f32 {
    let local=ggx_local(f,v);
    let c=abs(local.z);
    return 2.0*c/max(c+length(vec3f(f.alpha*local.xy,local.z)),1e-10);
}
fn fresnel_amplitude(cosine:f32,eta:f32)->f32 {
    let tr=sqrt(max(0.0,1.0-(1.0-cosine*cosine)/(eta*eta)));
    return (cosine-eta*tr)/max(1e-8,cosine+eta*tr);
}
fn reflectance(s:Surface,vh:f32)->vec3f {
    let f0=s.specular*(1.0-s.metal)+s.base*s.metal;
    let edge=s.grazing*(1.0-s.metal)+vec3f(s.metal);
    let f=f0+(edge-f0)*pow(1.0-vh,5.0);
    return with_film(s.film,f,vh,max(1.0,s.ior));
}
fn with_film(parameters:vec3f,f:vec3f,vh:f32,substrate:f32)->vec3f {
    if parameters.x<=0.0 || parameters.y<=0.0 {return f;}
    let film_ior=parameters.z;
    let ct=sqrt(max(0.0,1.0-(1.0-vh*vh)/(film_ior*film_ior)));
    let a=fresnel_amplitude(vh,film_ior);
    let b=fresnel_amplitude(ct,substrate/film_ior);
    let phase=(2.0*TAU*film_ior*parameters.y*ct)/vec3f(0.650,0.550,0.450);
    let ab=(2.0*a*b)*cos(phase);
    let film=clamp((vec3f(a*a+b*b)+ab)/max(vec3f(1e-6),vec3f(1.0+a*a*b*b)+ab),vec3f(0.0),vec3f(1.0));
    let bare=fresnel_amplitude(vh,substrate);
    return clamp(f+parameters.x*(film-vec3f(bare*bare)),vec3f(0.0),vec3f(1.0));
}
fn evaluate_base(s:Surface,wo:vec3f,wi:vec3f)->Evaluation {
    let nv=dot(s.normal,wo);let nl=dot(s.normal,wi);if nv<=0.0||nl<=0.0{return Evaluation(vec3f(0.0),0.0);}
    let h=unit(wo+wi);let vh=max(dot(wo,h),0.0);
    let f=reflectance(s,min(1.0,vh));
    let variance=pow(s.diffuse_roughness*PI*0.5,2.0);
    let diffuse=1.0-0.5*variance/(variance+0.33)
        +(0.45*variance/(variance+0.09))*max(0.0,dot(wo,wi)-nv*nl)/max(1e-6,max(nv,nl));
    let frame=ggx(s,s.rough);let d=distribution(frame,h);let mask_view=masking(frame,wo);
    let spec=d*mask_view*masking(frame,wi)/max(4.0*nv*nl,1e-10);
    let value=s.base*s.diffuse_weight*(1.0-s.metal)*(1.0-f)*diffuse/PI+f*spec;
    let p=probability(s.metal);return Evaluation(value,(1.0-p)*nl/PI+p*d*mask_view/max(4.0*nv,1e-10));
}
fn scatter_base(s:Surface,wo:vec3f,rng:ptr<function,u32>)->Scatter {
    let choose=random(rng);let u=random(rng);let v=random(rng);var wi:vec3f;
    let glossy=choose<probability(s.metal);
    if glossy {
        let h=visible_normal(ggx(s,s.rough),wo,u,v);
        if dot(wo,h)<=0.0{return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}
        wi=h*2.0*dot(wo,h)-wo;
    }else{wi=cosine(s.normal,u,v);}
    let evaluation=evaluate_base(s,wo,wi);let cos_l=dot(s.normal,wi);
    if evaluation.pdf<=0.0||cos_l<=0.0{return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}
    return Scatter(wi,evaluation.value*cos_l/evaluation.pdf,evaluation.pdf,1u,0u,0u,u32(glossy));
}
fn fresnel(cosine:f32,eta:f32)->f32 {
    let c=clamp(abs(cosine),0.0,1.0);let sin2=(1.0-c*c)/(eta*eta);if sin2>=1.0 {return 1.0;}
    let t=sqrt(1.0-sin2);let rs=(c-eta*t)/max(c+eta*t,1e-12);let rp=(eta*c-t)/max(eta*c+t,1e-12);return 0.5*(rs*rs+rp*rp);
}
fn coat_surface(s:Surface)->Surface {
    var c=s;c.base=vec3f(pow((s.coat_ior-1.0)/(s.coat_ior+1.0),2.0));c.metal=1.0;c.rough=s.coat_rough;c.anisotropy=s.coat_anisotropy;c.film=vec3f(0.0);c.tangent=s.coat_tangent;
    if dot(s.coat_normal,s.coat_normal)>0.5 {c.normal=s.coat_normal;}return c;
}
fn attenuation(s:Surface,wo:vec3f,wi:vec3f)->vec3f {
    let n=select(s.normal,s.coat_normal,dot(s.coat_normal,s.coat_normal)>0.5);
    let f=(1.0-s.coat*fresnel(dot(n,wo),s.coat_ior))*(1.0-s.coat*fresnel(abs(dot(n,wi)),s.coat_ior));
    return f*(1.0-s.coat*s.coat_darkening*(1.0-clamp(s.coat_color,vec3f(0.0),vec3f(1.0))));
}
fn glass_delta(s:Surface)->bool {
    return s.anisotropy==0.0 && (s.thin==1u || s.glass_rough<=0.01);
}
fn glass_fresnel(s:Surface,cosine:f32,eta:f32)->vec4f {
    let bare=fresnel(cosine,eta);
    if s.film.x<=0.0 || s.film.y<=0.0 || eta<1.0 || bare>=1.0 {return vec4f(bare);}
    let coated=with_film(s.film,vec3f(bare),clamp(cosine,0.0,1.0),eta);
    return vec4f(coated,(coated.x+coated.y+coated.z)/3.0);
}
fn glass_eval(s:Surface,wo:vec3f,wi:vec3f,eta:f32)->Evaluation {
    if glass_delta(s) {return Evaluation(vec3f(0.0),0.0);}
    let nv=dot(s.normal,wo);let nl=dot(s.normal,wi);if nv<=0.0 || abs(nl)<1e-8 || (s.thin==1u && nl<0.0) {return Evaluation(vec3f(0.0),0.0);}
    let reflection=nl>0.0;var h=unit(wo+wi*select(eta,1.0,reflection));if dot(h,s.normal)<0.0 {h=-h;}
    let oh=dot(wo,h);let ih=dot(wi,h);if oh<=0.0 || (reflection&&ih<=0.0) || (!reflection&&ih>=0.0) {return Evaluation(vec3f(0.0),0.0);}
    let frame=ggx(s,s.glass_rough);let d=distribution(frame,h);let mask_view=masking(frame,wo);
    let g=mask_view*masking(frame,wi);let film=glass_fresnel(s,oh,eta);let f=film.w;
    if reflection {return Evaluation(film.xyz*(d*g/max(4.0*nv*nl,1e-12)),f*d*mask_view/max(4.0*nv,1e-12));}
    let denom=max(pow(oh+eta*ih,2.0),1e-20);let value=d*g*abs(oh*ih)/max(nv*abs(nl)*denom,1e-20);
    return Evaluation(s.tint*(1.0-film.xyz)*value,(1.0-f)*d*mask_view*oh/nv*eta*eta*abs(ih)/denom);
}
fn under_evaluate(s:Surface,wo:vec3f,wi:vec3f,eta:f32)->Evaluation {
    let base=evaluate_base(s,wo,wi);let glass=glass_eval(s,wo,wi,eta);var coat=Evaluation(vec3f(0.0),0.0);if dot(s.normal,wi)>0.0 {coat=evaluate_base(coat_surface(s),wo,wi);}let pc=s.coat*0.25;
    let ratio=select(1.0,max(0.0,dot(s.coat_normal,wi))/max(1e-6,abs(dot(s.normal,wi))),dot(s.coat_normal,s.coat_normal)>0.5);
    return Evaluation((base.value*(1.0-s.transmission)+glass.value*s.transmission)*attenuation(s,wo,wi)+coat.value*s.coat*ratio,
        (1.0-pc)*((1.0-s.transmission)*base.pdf+s.transmission*glass.pdf)+pc*coat.pdf);
}
fn under_scatter(s:Surface,wo:vec3f,eta:f32,rng:ptr<function,u32>)->Scatter {
    if s.transmission==0.0 && s.coat==0.0 {return scatter_base(s,wo,rng);}
    let pc=s.coat*0.25;var wi:vec3f;var glossy=1u;
    if random(rng)<pc {let next=scatter_base(coat_surface(s),wo,rng);if next.valid==0u || dot(s.normal,next.direction)<=0.0 {return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}wi=next.direction;}
    else if random(rng)<s.transmission {
        let delta=glass_delta(s);var h=s.normal;
        if !delta {let u=random(rng);let v=random(rng);h=visible_normal(ggx(s,s.glass_rough),wo,u,v);}
        let oh=dot(wo,h);if oh<=0.0 {return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}
        let film=glass_fresnel(s,oh,eta);let reflection=random(rng)<film.w;
        if reflection {wi=h*(2.0*oh)-wo;}else if s.thin==1u {wi=-wo;}else {
            let k=1.0-(1.0-oh*oh)/(eta*eta);if k<0.0 {return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}wi=-wo/eta+h*(oh/eta-sqrt(k));
        }
        if (dot(s.normal,wi)>0.0)!=reflection {return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}
        if delta || (s.thin==1u && !reflection) {var weight=film.xyz/max(1e-20,film.w);if !reflection {weight=s.tint*(1.0-film.xyz)/max(1e-20,1.0-film.w);if s.thin==0u {weight/=eta*eta;}}
            return Scatter(unit(wi),weight*attenuation(s,wo,wi)/(1.0-pc),0.0,1u,1u,select(1u,0u,reflection),1u);}
    }else {let next=scatter_base(s,wo,rng);if next.valid==0u {return next;}wi=next.direction;glossy=next.glossy;}
    let e=under_evaluate(s,wo,wi,eta);if e.pdf<=0.0 {return Scatter(vec3f(0.0),vec3f(0.0),0.0,0u,0u,0u,0u);}
    return Scatter(unit(wi),e.value*abs(dot(s.normal,wi))/e.pdf,e.pdf,1u,0u,select(0u,1u,dot(s.normal,wi)<0.0),glossy);
}

// Disney volume LTC sheen, ported from the bundled Apache-2.0 OpenPBR lobe.
fn fuzz_coeffs(s:Surface,c:f32)->vec3f {
    let row=clamp(s.fuzz_rough,0.0,0.999999)*31.0;let col=clamp(c,0.0,0.999999)*31.0;
    let r=u32(row);let i=u32(col);let rf=fract(row);let cf=fract(col);
    return mix(mix(beaver_openpbr_luts.data[r*32u+i].xyz,beaver_openpbr_luts.data[r*32u+i+1u].xyz,cf),mix(beaver_openpbr_luts.data[(r+1u)*32u+i].xyz,beaver_openpbr_luts.data[(r+1u)*32u+i+1u].xyz,cf),rf);
}
fn fuzz_tangent(n:vec3f,wo:vec3f)->vec3f {
    let v=wo-n*dot(n,wo);if dot(v,v)>1e-10 {return unit(v);}return basis(n,vec3f(1.0,0.0,0.0));
}
fn fuzz_pdf(s:Surface,wo:vec3f,wi:vec3f)->f32 {
    let z=dot(s.normal,wi);if z<=0.0 || dot(s.normal,wo)<=0.0 {return 0.0;}
    let k=fuzz_coeffs(s,dot(s.normal,wo));let t=fuzz_tangent(s.normal,wo);let b=cross(s.normal,t);
    let v=vec3f(k.x*dot(t,wi)+k.y*z,k.x*dot(b,wi),z);let d=dot(v,v);
    if d<=0.0 {return 0.0;}return z/PI*pow(k.x/d,2.0);
}
fn fuzz_scale(s:Surface,wo:vec3f)->f32 {return 1.0-s.fuzz*fuzz_coeffs(s,dot(s.normal,wo)).z;}
fn fuzz_probability(s:Surface,wo:vec3f)->f32 {
    return clamp(s.fuzz*fuzz_coeffs(s,dot(s.normal,wo)).z*max(s.fuzz_color.x,max(s.fuzz_color.y,s.fuzz_color.z)),0.0,0.95);
}
fn evaluate(s:Surface,wo:vec3f,wi:vec3f,eta:f32)->Evaluation {
    let e=beaver_openpbr_prepared_evaluate(s.prepared,wi,select(0.0,1.0,s.diffuse_weight==0.0));
    return Evaluation(e.xyz/max(abs(dot(s.normal,wi)),1e-20),e.w);
}
fn scatter(s:Surface,wo:vec3f,eta:f32,rng:ptr<function,u32>)->Scatter {
    let u=random(rng);let v=random(rng);let w=random(rng);
    let next=beaver_openpbr_prepared_sample(s.prepared,vec3f(u,v,w),select(0.0,1.0,s.diffuse_weight==0.0));
    let delta=(next.flags&16u)!=0u;
    return Scatter(next.direction,next.weight,select(next.pdf,0.0,delta),
        select(0u,1u,next.flags!=0u && any(next.weight>vec3f(0.0))),select(0u,1u,delta),
        select(0u,1u,(next.flags&2u)!=0u),select(0u,1u,(next.flags&24u)!=0u));
}

fn mis(a:f32,b:f32)->f32 {let scale=max(max(a,b),1e-30);let x=a/scale;let y=b/scale;return x*x/max(x*x+y*y,1e-30);}
struct EmitterSample {radiance:vec3f,direction:vec3f,pdf:f32,visible:bool}
fn select_emitter(rng:ptr<function,u32>)->Emitter {
    let choose=random(rng);
    var low=0u;
    var high=params.environment_size.z;
    while low<high {
        let middle=(low+high)/2u;
        if emitters[middle].cdf<=choose {low=middle+1u;} else {high=middle;}
    }
    return emitters[min(low,params.environment_size.z-1u)];
}
fn emitter_sample(position:vec3f,normal:vec3f,rng:ptr<function,u32>)->EmitterSample {
    let miss=EmitterSample(vec3f(0.0),vec3f(0.0),0.0,false);
    if params.environment_size.z==0u {return miss;}
    let emitter = select_emitter(rng);
    let t=triangle_at(emitter.triangle);
    let root=sqrt(random(rng));
    let v=random(rng);
    let bary=vec3f(1.0-root,root*(1.0-v),root*v);
    let delta=t.p0.xyz*bary.x+t.p1.xyz*bary.y+t.p2.xyz*bary.z-position;
    let distance2=dot(delta,delta);
    let wi=unit(delta);
    let light_normal=unit(cross(t.p1.xyz-t.p0.xyz,t.p2.xyz-t.p0.xyz));
    let facing=dot(light_normal,-wi);
    let m=materials[u32(t.p0.w)];
    if distance2<=1e-8 || abs(facing)<=1e-8 || (m.physical.z>=0.5 && facing<=0.0) {return miss;}
    let origin=position+normal*select(-params.transport.w,params.transport.w,dot(normal,wi)>0.0);
    let visible=shadow_hit(Ray(origin,wi),false,emitter.triangle,rng).index==emitter.triangle;
    let uv=uv_at(t,bary);
    // Scattered rays hit a partially present emitter in proportion to its
    // presence; light samples weight its emission the same way.
    let presence=clamp(m.surface.y*sample_map(m.maps[4],uv).x,0.0,1.0);
    if presence<=0.0 {return miss;}
    let light_surface=surface(Hit(0.0,emitter.triangle,bary),Ray(position+delta,wi));
    let emission=beaver_openpbr_prepare(light_surface.reference).emission*presence;
    return EmitterSample(emission,wi,emitter.area_pdf*distance2/abs(facing),visible);
}

fn sample_emitter(position:vec3f,normal:vec3f,rng:ptr<function,u32>)->EmitterSample {
    let sample=emitter_sample(position,normal,rng);
    if sample.visible {return sample;}
    return EmitterSample(vec3f(0.0),vec3f(0.0),0.0,false);
}

// Translucent shadows, spatial light groups and media light sampling. These
// mirror TraceScene::shadow_transmittance, emitters::Distribution::sample and
// TraceScene::volume_direct on the CPU.
const MAX_SHADOW_CROSSINGS:u32=16u;
const MAX_VOLUME_EVENTS:u32=256u;
const LIGHT_GROUP_GLOBAL_SHARE:f32=0.15;
struct MediaStack {extinction:array<vec4f,8>,count:u32}
struct ShadowResult {transmittance:vec3f,crossed:bool,visible:bool}
// Adobe's straight-through probability is the translucent share scaled by
// (1 - specular roughness); the rough remainder is left to scattered paths.
// Without glass caustics, scattered paths from diffuse points no longer carry
// light through these surfaces, so shadow rays take the whole translucent share.
fn caustic_free_share(probability:f32,roughness:f32)->f32 {
    return min(1.0,probability/max(1.0-clamp(roughness,0.0,1.0),1e-6));
}
fn shadow_transmittance(origin_in:vec3f,wi:vec3f,target_index:u32,stack_in:MediaStack,full_share:bool,rng:ptr<function,u32>)->ShadowResult {
    var origin=origin_in;var stack=stack_in;var transmittance=vec3f(1.0);var crossed=false;
    let blocked=ShadowResult(vec3f(0.0),false,false);
    for(var crossing=0u;crossing<MAX_SHADOW_CROSSINGS;crossing++) {
        let h=shadow_hit(Ray(origin,wi),false,target_index,rng);
        if page_fault!=0u {return blocked;}
        if h.index==MISS {return ShadowResult(transmittance,crossed,target_index==MISS);}
        if stack.count>0u {transmittance*=exp(-stack.extinction[stack.count-1u].xyz*h.distance);}
        if h.index==target_index {return ShadowResult(transmittance,crossed,true);}
        if params.reconstruction.w<0.5 {return blocked;}
        let t=triangle_at(h.index);let m=materials[u32(t.p0.w)];let uv=uv_at(t,h.bary);
        let outward=unit(cross(t.p1.xyz-t.p0.xyz,t.p2.xyz-t.p0.xyz));
        let cos_theta=dot(outward,-wi);
        let a=reference_at(m,uv,outward,vec3f(0.0),outward,vec3f(0.0),-wi,vec3f(1.0));
        let crossing_shadow=beaver_openpbr_shadow_interface(a,cos_theta,a.p[15].w);
        if crossing_shadow.transmission.w<=0.0 {return blocked;}
        var share=crossing_shadow.transmission.w;
        if full_share {share=caustic_free_share(share,a.p[1].z);}
        transmittance*=crossing_shadow.transmission.xyz*share;
        crossed=true;
        if m.transmission.z<=0.5 {
            if cos_theta>0.0 {
                if stack.count>=8u {return blocked;}
                stack.extinction[stack.count]=vec4f(crossing_shadow.extinction,0.0);stack.count++;
            } else if stack.count>0u {stack.count--;}
        }
        if max(transmittance.x,max(transmittance.y,transmittance.z))<=1e-7 {return blocked;}
        origin=origin+wi*h.distance+select(-outward,outward,dot(outward,wi)>0.0)*params.transport.w;
    }
    return blocked;
}
struct LightGroup {first:u32,count:u32,center:vec3f,radius:f32,power:f32,normal:vec3f,planar:bool}
fn light_group(index:u32)->LightGroup {
    let base=2u*params.environment_size.z+3u*index;
    let a=emitters[base];let b=emitters[base+1u];let c=emitters[base+2u];
    return LightGroup(a.triangle,b.triangle,vec3f(a.cdf,a.area_pdf,a.padding),b.cdf,b.area_pdf,vec3f(c.cdf,c.area_pdf,c.padding),c.triangle==1u);
}
fn light_group_importance(g:LightGroup,position:vec3f)->f32 {
    let offset=position-g.center;
    if g.planar && dot(g.normal,offset)<=0.0 {return 0.0;}
    return g.power/max(max(dot(offset,offset),g.radius*g.radius),1e-12);
}
fn light_group_total(position:vec3f)->f32 {
    var total=0.0;
    for(var i=0u;i<params.lobe_depth.w;i++) {total+=light_group_importance(light_group(i),position);}
    return total;
}
fn light_group_probability(g:LightGroup,position:vec3f,total:f32)->f32 {
    var spatial=g.power;
    if total>0.0 && total<1e30 {spatial=light_group_importance(g,position)/total;}
    return (1.0-LIGHT_GROUP_GLOBAL_SHARE)*spatial+LIGHT_GROUP_GLOBAL_SHARE*g.power;
}
// Area PDF of an emissive triangle under spatial light sampling from a point.
fn light_area_pdf(t:Triangle,position:vec3f)->f32 {
    let group=u32(t.p2.w)>>1u;
    if params.lobe_depth.w==0u || group==0u || t.p1.w<=0.0 {return t.p1.w;}
    let g=light_group(group-1u);
    return t.p1.w/max(g.power,1e-30)*light_group_probability(g,position,light_group_total(position));
}
fn sample_light_emitter(position:vec3f,rng:ptr<function,u32>)->Emitter {
    if params.lobe_depth.w==0u {return select_emitter(rng);}
    let total=light_group_total(position);
    let choose=random(rng);
    var cumulative=0.0;var chosen=params.lobe_depth.w-1u;
    for(var i=0u;i<params.lobe_depth.w;i++) {
        cumulative+=light_group_probability(light_group(i),position,total);
        if choose<cumulative {chosen=i;break;}
    }
    let g=light_group(chosen);
    let probability=light_group_probability(g,position,total);
    let pick=random(rng);
    let offset=params.environment_size.z+g.first;
    var low=0u;var high=g.count;
    while low<high {let middle=(low+high)/2u;if emitters[offset+middle].cdf<=pick {low=middle+1u;} else {high=middle;}}
    let entry=emitters[offset+min(low,g.count-1u)];
    return Emitter(entry.triangle,entry.cdf,entry.area_pdf*probability,0.0);
}
struct LightPoint {offset:vec3f,direction:vec3f,pdf:f32,triangle:u32,bary:vec3f}
// A point on an emitter chosen for a shading point, without visibility or
// emission: callers shade the emitter only once its shadow ray reaches it.
fn light_point(position:vec3f,rng:ptr<function,u32>)->LightPoint {
    let miss=LightPoint(vec3f(0.0),vec3f(0.0),0.0,MISS,vec3f(0.0));
    if params.environment_size.z==0u {return miss;}
    let emitter=sample_light_emitter(position,rng);
    let t=triangle_at(emitter.triangle);
    let root=sqrt(random(rng));
    let v=random(rng);
    let bary=vec3f(1.0-root,root*(1.0-v),root*v);
    let delta=t.p0.xyz*bary.x+t.p1.xyz*bary.y+t.p2.xyz*bary.z-position;
    let distance2=dot(delta,delta);
    let wi=unit(delta);
    let light_normal=unit(cross(t.p1.xyz-t.p0.xyz,t.p2.xyz-t.p0.xyz));
    let facing=dot(light_normal,-wi);
    let m=materials[u32(t.p0.w)];
    if distance2<=1e-8 || abs(facing)<=1e-8 || (m.physical.z>=0.5 && facing<=0.0) {return miss;}
    if m.surface.y*sample_map(m.maps[4],uv_at(t,bary)).x<=0.0 {return miss;}
    return LightPoint(delta,wi,emitter.area_pdf*distance2/abs(facing),emitter.triangle,bary);
}
// Emitted radiance toward a shading point from a sampled emitter point.
fn light_radiance(light:LightPoint,position:vec3f)->vec3f {
    let light_surface=surface(Hit(0.0,light.triangle,light.bary),Ray(position+light.offset,light.direction));
    // Weighted by presence, as in emitter_sample.
    let presence=clamp(light_surface.reference.p[3].w,0.0,1.0);
    return beaver_openpbr_prepare(light_surface.reference).emission*presence;
}
fn henyey_greenstein(g_in:f32,cosine:f32)->f32 {
    let g=clamp(g_in,-0.999,0.999);
    let denominator=max(1.0+g*g-2.0*g*cosine,1e-12);
    return (1.0-g*g)/(4.0*PI*denominator*sqrt(denominator));
}
// Share of straight-through shadow transport assigned to a shading point; see
// shadow_origin_weight on the CPU.
fn shadow_origin_weight(s:Surface)->f32 {
    let a=s.reference;
    let diffuse=(1.0-clamp(a.p[1].x,0.0,1.0))*(1.0-clamp(a.p[3].y,0.0,1.0))*clamp(a.p[0].w,0.0,1.0);
    if diffuse>0.01 || a.p[11].w>0.01 {return 1.0;}
    return clamp(4.0*a.p[1].z,0.0,1.0);
}
// Next-event estimation for a surface or medium scattering vertex: three
// studio lights, one emitter and one environment sample. A single call site
// keeps one inlined copy of the BSDF evaluation and shadow loop per pipeline.
struct DirectLight {reflected:vec3f,transmitted:vec3f}
fn direct_light(volume:bool,position:vec3f,s:Surface,wo:vec3f,eta:f32,g:f32,reflected_stack:MediaStack,transmitted_stack:MediaStack,origin_weight:f32,hide_refraction:bool,rng:ptr<function,u32>)->DirectLight {
    var result=DirectLight(vec3f(0.0),vec3f(0.0));
    // Diffuse surfaces and media start the caustic paths that are omitted
    // without glass caustics (see trace), so their shadow rays carry the whole
    // translucent share.
    let full_share=params.reconstruction.w>0.5 && (volume || origin_weight>=1.0);
    for(var k=0u;k<5u;k++) {
        var wi=vec3f(0.0);var target_index=MISS;var light=vec3f(0.0);var pdf=0.0;
        var emitter=LightPoint(vec3f(0.0),vec3f(0.0),0.0,MISS,vec3f(0.0));
        if k<3u {
            var strength=params.light.x;
            wi=studio_direction(params.key_direction.xyz,select(0.0,params.key_direction.w,k==0u && strength>0.0),rng);
            var color=params.key_color.xyz;
            if k==1u {wi=unrotate(params.fill_direction.xyz);strength=params.light.y;color=params.fill_color.xyz;}
            if k==2u {wi=unrotate(params.rim_direction.xyz);strength=params.rim_direction.w;color=params.rim_color.xyz;}
            if strength<=0.0 {continue;}
            light=color*strength*2.0;
        } else if k==3u {
            emitter=light_point(position,rng);
            if emitter.pdf<=0.0 {continue;}
            wi=emitter.direction;target_index=emitter.triangle;pdf=emitter.pdf;
            // Emission is shaded below, once the shadow ray reaches the emitter.
            light=vec3f(1.0);
        } else {
            let sample=sample_environment(rng);
            if sample.pdf<=0.0 {continue;}
            wi=sample.direction;pdf=sample.pdf;light=environment(wi);
        }
        var f=vec3f(0.0);var scatter_pdf=0.0;var cosine=1.0;
        if volume {
            let phase=henyey_greenstein(g,dot(-wo,wi));
            f=vec3f(phase);scatter_pdf=phase;
        } else {
            let e=evaluate(s,wo,wi,eta);
            cosine=dot(s.normal,wi);
            f=e.value*abs(cosine);scatter_pdf=e.pdf;
            if k==4u && params.reconstruction.z<0.5 && cosine>0.0 {f=environment_diffuse(s,wo,wi)*abs(cosine);}
            // Light refracted through this surface toward the diffuse point
            // that reached it is carried by that point's shadow rays.
            if hide_refraction && cosine<0.0 {f=environment_diffuse(s,wo,wi)*abs(cosine);}
        }
        // A sample that contributes nothing needs no shadow ray; for example an
        // environment direction below an opaque surface. The estimate is unchanged.
        let reach=f*light;
        if max(reach.x,max(reach.y,reach.z))<=0.0 {continue;}
        var origin=position;var stack=reflected_stack;
        if !volume {
            let side=dot(s.geometric,wi)>0.0;
            origin=position+s.geometric*select(-params.transport.w,params.transport.w,side);
            if !side {stack=transmitted_stack;}
        }
        let shadow=shadow_transmittance(origin,wi,target_index,stack,full_share,rng);
        if !shadow.visible {continue;}
        if k==3u {light=light_radiance(emitter,position);}
        // Samples that crossed translucent surfaces cannot be found by BSDF
        // sampling, so they take no MIS; surfaces scale them by origin_weight.
        var weight=1.0;
        if k>=3u {weight=select(mis(pdf,scatter_pdf),1.0,shadow.crossed)/pdf;}
        if shadow.crossed && !volume {weight*=origin_weight;}
        let value=f*light*shadow.transmittance*weight;
        if volume || cosine<0.0 {result.transmitted+=value;} else {result.reflected+=value;}
    }
    return result;
}

fn sample_haze_lights(point:vec3f,rng:ptr<function,u32>)->vec3f {
    let light=sample_emitter(point,vec3f(0.0),rng);
    var incoming=vec3f(0.0);
    if light.pdf>0.0 {incoming=light.radiance/light.pdf;}
    // Naga evaluates both operands of && and ||, so disabled lights are
    // skipped with nested ifs rather than tracing their shadow rays.
    if params.light.x>0.0 {
        if shadow_hit(Ray(point,studio_direction(params.key_direction.xyz,params.key_direction.w,rng)),false,MISS,rng).index==MISS {
            incoming+=params.key_color.xyz*(2.0*params.light.x);
        }
    }
    if params.light.y>0.0 {
        if shadow_hit(Ray(point,unrotate(params.fill_direction.xyz)),false,MISS,rng).index==MISS {
            incoming+=params.fill_color.xyz*(2.0*params.light.y);
        }
    }
    if params.rim_direction.w>0.0 {
        if shadow_hit(Ray(point,unrotate(params.rim_direction.xyz)),false,MISS,rng).index==MISS {
            incoming+=params.rim_color.xyz*(2.0*params.rim_direction.w);
        }
    }
    let z=1.0-2.0*random(rng);
    let phi=TAU*random(rng);
    let radius=sqrt(1.0-z*z);
    let wi=vec3f(radius*cos(phi),radius*sin(phi),z);
    if shadow_hit(Ray(point,wi),false,MISS,rng).index==MISS {
        incoming+=environment(wi)*(4.0*PI);
    }
    return incoming;
}

// Single scattering along the camera segment, in normalized scene units.
fn camera_haze(ray:Ray,distance:f32,rng:ptr<function,u32>)->vec4f {
    let density=params.atmosphere.x;
    let segment=min(distance,params.volume.x);
    let steps=u32(clamp(ceil(segment/params.volume.y),1.0,64.0));
    let step_length=segment/f32(steps);
    let light_samples=u32(params.volume.z);
    var scattering=vec3f(0.0);
    for (var index=0u; index<steps; index+=1u) {
        let t=(f32(index)+random(rng))*step_length;
        let point=ray.origin+ray.direction*t;
        var incoming=vec3f(0.0);
        for (var sample=0u; sample<light_samples; sample+=1u) {
            incoming+=sample_haze_lights(point,rng);
        }
        let weight=density*step_length*exp(-density*t)/(4.0*PI*f32(light_samples));
        scattering+=incoming*weight;
    }
    return vec4f(scattering,exp(-density*segment));
}

struct Transport {total:vec3f, transmitted:vec3f}
fn contribute(radiance:ptr<function,Transport>,value:vec3f,transmitted:bool) {
    (*radiance).total+=value;
    if transmitted {(*radiance).transmitted+=value;}
}
// Preset ramp coefficients come from the same host table as the CPU renderer.
fn stylized_diffuse(cosine: f32) -> f32 {
    if params.shader_ramp.w < 0.0 {
        return smoothstep(params.shader_ramp.y, params.shader_ramp.z, cosine);
    }
    if cosine >= params.shader_ramp.z { return 1.0; }
    if cosine >= params.shader_ramp.y { return params.shader_ramp.w; }
    return 0.0;
}
// Preset IDs and palette equations mirror ShaderPreset in shader_presets.rs.
fn stylized_finish(base: vec3f, light: vec3f, facing: f32) -> vec3f {
    let color = base * light;
    switch params.shader_style {
        case 2u: { // Anime Cel
            let luma = dot(light, vec3f(0.2126, 0.7152, 0.0722));
            let rim = (1.0 - smoothstep(0.08, 0.23, facing)) * luma * 0.16;
            let shade = 1.0 - smoothstep(0.08, 0.45, luma);
            return color * (vec3f(1.0) + shade * vec3f(-0.24, -0.14, 0.31))
                + rim * vec3f(0.70, 0.85, 1.0);
        }
        case 4u: { return mix(color, vec3f(0.74, 0.61, 0.73) * light, 0.09); }
        case 6u: { return mix(color, vec3f(0.91, 0.87, 0.82) * light, 0.06); }
        case 7u: { return mix(color, vec3f(0.81, 0.79, 0.73) * light, 0.05); }
        case 8u: { return mix(color, vec3f(0.82, 0.77, 0.72) * light, 0.12); }
        default: { return color; }
    }
}
fn painted_pigment(base: vec3f, light: vec3f, uv: vec2f, response: f32) -> vec3f {
    let value = dot(light, vec3f(0.2126, 0.7152, 0.0722));
    let tint = mix(params.paint_shadows.xyz, params.paint_highlights.xyz, smoothstep(0.08, 0.85, value));
    let flow = sin(uv.x * 28.0 + uv.y * 17.0);
    let wash = sin(uv.x * 51.0 - uv.y * 31.0 + flow);
    let stroke = sin(uv.y * 143.0 + uv.x * 39.0 + 2.5 * flow);
    let density = 1.0 + response * params.paint_shadows.w * (0.18 * wash + 0.09 * stroke);
    return base * mix(vec3f(1.0), tint, response) * density;
}

struct PaintedLighting { beauty: vec3f, adjustment: vec3f }

fn stylized_surface(s: Surface, eye: vec3f, uv: vec2f, paint: vec3f, rng: ptr<function, u32>) -> PaintedLighting {
    var accents = vec3f(0.0);
    var adjusted_accents = vec3f(0.0);
    // Toon shadows take their ambient fill from the environment image.
    var light = select(vec3f(0.0), params.environment.yzw * (params.light.z * params.shader_ramp.x * params.toon_shadow_ambient), params.scene.w != 0u);
    let other = params.paint_weights[1].w;
    var adjusted_light = light * (params.paint_weights[0].w - other);
    let directions = array(params.key_direction.xyz, params.fill_direction.xyz, params.rim_direction.xyz);
    let colors = array(params.key_color.xyz, params.fill_color.xyz, params.rim_color.xyz);
    let strengths = array(params.light.x, params.light.y, params.rim_direction.w);
    for (var i = 0u; i < 3u; i++) {
        let strength = strengths[i];
        let wi = studio_direction(directions[i], select(0.0, params.key_direction.w, i == 0u && strength > 0.0), rng);
        let band = stylized_diffuse(dot(s.normal, wi));
        // Naga evaluates both operands of &&: test visibility only for lit sides.
        if !(band > 0.0 && strength > 0.0 && dot(s.geometric, wi) > 0.0) { continue; }
        if visible(s, wi, rng) {
            let diffuse = colors[i] * (band * strength * (2.0 / PI));
            light += diffuse;
            adjusted_light += diffuse * (params.paint_weights[0][i] - other);
            if params.shader_style == 9u {
                let cosine = max(0.0, dot(s.normal, wi));
                let half_vector = unit(eye + wi);
                let specular = pow(max(0.0, dot(s.normal, half_vector)), 6.0 + 64.0 * (1.0 - s.rough)) * cosine;
                let rim = (1.0 - smoothstep(0.08, 0.45, dot(s.normal, eye))) * cosine;
                let f0 = mix(s.specular, s.base, s.metal);
                let lit_color = colors[i] * strength;
                let highlight = lit_color * f0 * specular * paint.y;
                let edge = select(vec3f(0.0), lit_color * s.base * rim * paint.z, i == 2u);
                accents += highlight + edge;
                adjusted_accents += highlight * (params.paint_weights[1].y - other)
                    + edge * (params.paint_weights[0].z - other);
            }
        }
    }
    let emitter = sample_emitter(s.position, s.geometric, rng);
    if emitter.pdf > 0.0 && dot(s.geometric, emitter.direction) > 0.0 {
        let diffuse = emitter.radiance * (stylized_diffuse(dot(s.normal, emitter.direction)) / (PI * emitter.pdf));
        light += diffuse;
        adjusted_light += diffuse * (params.paint_weights[1].x - other);
    }
    if params.shader_style == 9u {
        let pigment = painted_pigment(s.base, light, uv, paint.x);
        return PaintedLighting(pigment * light + accents, pigment * adjusted_light + adjusted_accents);
    }
    return PaintedLighting(stylized_finish(s.base, light, dot(s.normal, eye)), vec3f(0.0));
}
fn softened_glass(s: Surface, frosting: f32) -> f32 {
    if s.transmission > 0.0 && (params.atmosphere.y > 0.0 || frosting > 0.0) {
        let variance = pow(s.glass_rough, 4.0) + pow(params.atmosphere.y, 4.0) + pow(frosting, 4.0);
        return sqrt(sqrt(min(1.0, variance)));
    }
    return s.glass_rough;
}

fn photon_medium_supported(s: Surface) -> bool {
    return s.thin == 1u || (s.dispersion == 0.0 && all(s.scattering == vec3f(0.0)));
}

fn photon_cell(position: vec3f, radius: f32) -> vec3i {
    return vec3i(floor(position / radius));
}

fn photon_key(cell: vec3i) -> f32 {
    let xyz = bitcast<vec3u>(cell);
    return f32(((xyz.x * 73856093u) ^ (xyz.y * 19349663u) ^ (xyz.z * 83492791u)) & 0x00ffffffu);
}

// Diffuse component shared by gathering and the reciprocal path exclusion.
fn photon_diffuse(s: Surface, wo: vec3f, wi: vec3f) -> vec3f {
    return environment_diffuse(s, wo, wi);
}
fn caustic_specular(s:Surface,next:Scatter)->bool {
    return next.delta==1u || (next.glossy==1u && s.reference.p[1].z<=0.001 &&
        s.reference.p[1].w==0.0 && s.reference.p[9].w==0.0 && s.reference.p[11].w==0.0);
}
fn environment_diffuse(s: Surface, wo: vec3f, wi: vec3f) -> vec3f {
    return beaver_openpbr_prepared_evaluate(s.prepared,wi,2.0).xyz/max(abs(dot(s.normal,wi)),1e-20);
}

fn gather_photons(s: Surface, material: u32, wo: vec3f) -> vec3f {
    let radius = params.photon_settings.x;
    let radius2 = radius * radius;
    let count = params.photon_state.y;
    let center = photon_cell(s.position, radius);
    var sum = vec3f(0.0);
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let cell = center + vec3i(x, y, z);
                let key = photon_key(cell);
                var low = 0u;
                var high = count;
                while low < high {
                    let middle = (low + high) / 2u;
                    if film[middle * 2u + 1u].beauty.w < key { low = middle + 1u; }
                    else { high = middle; }
                }
                for (var i = low; i < count; i++) {
                    let direction = film[i * 2u + 1u];
                    if direction.beauty.w != key { break; }
                    let location = film[i * 2u];
                    if u32(location.beauty.w) != material ||
                        any(photon_cell(location.beauty.xyz, radius) != cell) { continue; }
                    let delta = location.beauty.xyz - s.position;
                    let distance2 = dot(delta, delta);
                    if distance2 < radius2 && dot(s.geometric, location.transmission.xyz) > 0.9 &&
                        abs(dot(delta, s.geometric)) < radius * params.photon_settings.y {
                        sum += direction.transmission.xyz * photon_diffuse(s, wo, direction.beauty.xyz) *
                            (1.0 - distance2 / radius2);
                    }
                }
            }
        }
    }
    return sum * (2.0 / (PI * radius2 * f32(params.photon_state.x)));
}

fn launch_photon(position: vec3f, normal: vec3f, rng: ptr<function, u32>) -> vec4f {
    let delta = params.photon_guide.xyz - position;
    let distance2 = dot(delta, delta);
    let radius2 = params.photon_guide.w * params.photon_guide.w;
    let strength = params.photon_settings.z;
    if strength <= 0.0 || distance2 <= radius2 {
        return vec4f(cosine(normal, random(rng), random(rng)), PI);
    }
    let axis = unit(delta);
    let sin2 = radius2 / distance2;
    let width = max(1e-6, sin2 / (1.0 + sqrt(1.0 - sin2)));
    var direction: vec3f;
    let guided = random(rng) < strength;
    if guided {
        let z = 1.0 - random(rng) * width;
        let angle = TAU * random(rng);
        let radial = sqrt(1.0 - z * z);
        direction = basis(axis, vec3f(radial * cos(angle), radial * sin(angle), z));
    } else {
        direction = cosine(normal, random(rng), random(rng));
    }
    let cosine_term = max(0.0, dot(normal, direction));
    let cone_pdf = select(0.0, 1.0 / (TAU * width), guided || dot(axis, direction) >= 1.0 - width);
    let pdf = (1.0 - strength) * cosine_term / PI + strength * cone_pdf;
    return vec4f(direction, cosine_term / max(1e-20, pdf));
}

@compute @workgroup_size(64)
fn trace_photons(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= params.tile.x { return; }
    let destination = id.x * 2u;
    film[destination] = FilmPixel();
    film[destination + 1u] = FilmPixel();

    var rng = (id.x + params.photon_state.w) ^ 0xa5ca71c5u ^ params.sampling.x;
    let emitter = select_emitter(&rng);
    let t = triangle_at(emitter.triangle);
    let root = sqrt(random(&rng));
    let v = random(&rng);
    let bary = vec3f(1.0 - root, root * (1.0 - v), root * v);
    let point = t.p0.xyz * bary.x + t.p1.xyz * bary.y + t.p2.xyz * bary.z;
    let normal = unit(cross(t.p1.xyz - t.p0.xyz, t.p2.xyz - t.p0.xyz));
    let light = materials[u32(t.p0.w)];
    let analytic = light.physical.z >= 0.5;
    let outward = select(-normal, normal, analytic || random(&rng) < 0.5);
    let uv = uv_at(t, bary);
    // Emission is weighted by presence, as in light sampling.
    let presence = clamp(light.surface.y * sample_map(light.maps[4], uv).x, 0.0, 1.0);
    if presence <= 0.0 { return; }
    let emission = light.emission.xyz * sample_map(light.maps[9], uv) *
        max(0.0, light.emission.w * sample_map(light.maps[10], uv).x) * presence;
    let launch = launch_photon(point, outward, &rng);
    if launch.w == 0.0 { return; }
    var power = emission * (launch.w * select(2.0, 1.0, analytic) / max(1e-20, emitter.area_pdf));
    var ray = Ray(point + outward * (2.0 * params.transport.w), launch.xyz);
    var media: array<vec4f, 8>;
    var medium_count = 0u;
    var transmitted = false;
    for (var depth = 0u; depth < params.photon_state.z; depth++) {
        let h = hit(ray);
        if h.index == MISS { return; }
        if medium_count > 0u { power *= exp(-media[medium_count - 1u].xyz * h.distance); }
        let material = u32(triangle_at(h.index).p0.w);
        let properties = materials[material];
        if properties.photon.x == 0u { return; }
        var s = surface(h, ray);
        s.glass_rough = softened_glass(s, properties.transmission.w);
        if transmitted && s.front == 1u && s.transmission < 1.0 && s.metal < 1.0 &&
            any(s.base > vec3f(0.0)) {
            if all(power >= vec3f(0.0)) && all(power < vec3f(1e30)) && any(power > vec3f(0.0)) {
                film[destination] = FilmPixel(vec4f(s.position, f32(material)), vec4f(s.geometric, 1.0), vec4f(0.0));
                let key = photon_key(photon_cell(s.position, params.photon_settings.x));
                film[destination + 1u] = FilmPixel(vec4f(-ray.direction, key), vec4f(power, 0.0), vec4f(0.0));
            }
            return;
        }
        var current = select(s.ior, 1.0, s.front == 1u);
        if medium_count > 0u { current = media[medium_count - 1u].w; }
        var target_ior = 1.0;
        if s.front == 1u { target_ior = s.ior; }
        else if medium_count > 1u { target_ior = media[medium_count - 2u].w; }
        let eta = target_ior / current;
        s.reference.p[18]=vec4f(power,select(target_ior,current,s.front==1u));
        if s.transmission>0.0 && (params.atmosphere.y>0.0 || properties.transmission.w>0.0) {
            s.reference.p[1].z=s.glass_rough;
        }
        s.prepared=beaver_openpbr_prepare(s.reference);
        let derived=beaver_openpbr_prepared_properties(s.prepared,s.reference.p[15].w);
        s.absorption=derived.absorption;
        s.scattering=derived.scattering;
        s.scattering_anisotropy=derived.anisotropy;
        s.emission=derived.emission;
        let next = scatter(s, -ray.direction, eta, &rng);
        let inside = dot(next.direction, s.geometric) < 0.0;
        if next.valid == 0u || !caustic_specular(s,next) || inside != (next.transmitted == 1u) { return; }
        power *= next.weight;
        if next.transmitted == 1u && s.thin == 0u {
            if !photon_medium_supported(s) { return; }
            power *= eta * eta;
            if s.front == 1u {
                if medium_count == 8u { return; }
                media[medium_count] = vec4f(s.absorption, s.ior);
                medium_count++;
            } else if medium_count > 0u { medium_count--; }
        }
        if !all(abs(power) < vec3f(1e30)) { return; }
        transmitted = transmitted || next.transmitted == 1u;
        ray = Ray(s.position + s.geometric * select(2.0 * params.transport.w, -2.0 * params.transport.w, inside), next.direction);
    }
}

fn trace(initial:Ray,primary_hit:Hit,rng:ptr<function,u32>)->FilmPixel {
    var ray=initial;
    var radiance=Transport(vec3f(0.0),vec3f(0.0));
    var lobe_depth=vec3u(0u);
    var environment_weight=vec3f(1.0);
    var direct=radiance;
    var adjustment=radiance;
    var direct_adjustment=radiance;
    let other = params.paint_weights[1].w;
    var continued=false;
    var crossed_glass=false;
    var photon_depth = 0u;
    var photon_chain = false;
    var photon_fraction = vec3f(0.0);
   var throughput=vec3f(1.0);var eta_scale=1.0;var previous_pdf=0.0;var previous_position=vec3f(0.0);var previous_delta=true;var media:array<vec4f,8>;var media_scattering:array<vec4f,8>;var medium_count=0u;
    // Media scattering events do not use the surface bounce budget.
    var volume_events=0u;
    // Straight-through share of the light reached across translucent surfaces
    // already estimated by the last light-sampling vertex (none for the camera).
    var chain_probability=0.0;var chain_crossed=false;
    // Glass caustics off (translucent shadows active): light reached from a
    // diffuse point or medium event only through refractive crossings of
    // translucent surfaces and mirror-smooth bounces is a caustic. It is
    // omitted; the receiver's shadow rays carry the straight-through light.
    var caustic_receiver=false;var caustic_chain=false;
    var depth=0u;
    loop {
        if depth>params.tile.w {break;}
        if depth==1u && !continued {direct=radiance;direct_adjustment=adjustment;continued=true;}
        var h=primary_hit;if depth>0u {h=scatter_hit(ray,rng);}
        if h.index==MISS {
            var weight=1.0;if depth>0u && !previous_delta {weight=mis(previous_pdf,environment_pdf(ray.direction));}
            if chain_crossed {weight*=1.0-chain_probability;}
            if caustic_chain {weight=0.0;}
            contribute(&radiance,throughput*environment(ray.direction)*environment_weight*weight,crossed_glass);
            break;
        }
        var volume_vertex=false;var scatter_position=vec3f(0.0);var scatter_g=0.0;
        if medium_count>0u {
            let index=medium_count-1u;
            let scattering=media_scattering[index];
            let extinction=media[index].xyz+scattering.xyz;
            if all(scattering.xyz<=vec3f(0.0)) {
                throughput*=exp(-extinction*h.distance);
            } else {
                // Spectral MIS free-flight sampling (Adobe openpbr_homogeneous_volume.h).
                let albedo=select(vec3f(0.0),scattering.xyz/max(extinction,vec3f(1e-30)),extinction>vec3f(0.0));
                var probability=abs(throughput)*albedo;
                let total=probability.x+probability.y+probability.z;
                if total>=1.17549435e-38 && total<1e30 {probability/=total;} else {probability=vec3f(1.0/3.0);}
                let choice=random(rng);
                var channel=2u;if choice<probability.x {channel=0u;} else if choice<probability.x+probability.y {channel=1u;}
                var distance=h.distance;
                if extinction[channel]>0.0 {distance=min(distance,-log(max(1.0-random(rng),1e-12))/extinction[channel]);}
                let transmittance=exp(-extinction*distance);
                if distance<h.distance {
                    let pdf=dot(probability,transmittance*extinction);
                    if pdf<=0.0 {break;}
                    throughput*=transmittance*scattering.xyz/pdf;
                    volume_events++;
                    if volume_events>MAX_VOLUME_EVENTS || !all(abs(throughput)<vec3f(1e30)) {break;}
                    if volume_events>32u && params.transport.x>0.0 {let peak=clamp(max(throughput.x,max(throughput.y,throughput.z))*eta_scale,0.0,1.0);let survival=clamp(pow(peak,params.transport.x),0.05,0.95);if random(rng)>survival{break;}throughput/=survival;}
                    volume_vertex=true;
                    scatter_position=ray.origin+ray.direction*distance;
                    scatter_g=scattering.w;
                } else {
                let survive=dot(probability,transmittance);
                if survive<=0.0 {break;}
                throughput*=transmittance/survive;
                }
            }
        }
        var s:Surface;var wo=-ray.direction;var eta=1.0;var origin_weight=1.0;var hide_refraction=false;var translucency=0.0;
        var supported_photon_medium=false;var photon_enabled=false;
        var reflected_stack=MediaStack(array<vec4f,8>(),medium_count);
        for(var i=0u;i<medium_count;i++) {reflected_stack.extinction[i]=vec4f(media[i].xyz+media_scattering[i].xyz,0.0);}
        var transmitted_stack=reflected_stack;
        if !volume_vertex {
        if depth==0u && params.atmosphere.x>0.0 {
            let haze=camera_haze(ray,h.distance,rng);
            contribute(&radiance,haze.xyz,params.volume.w>0.0);
            throughput=vec3f(haze.w);
        }
        s=surface(h,ray);
        let material = u32(triangle_at(h.index).p0.w);
        let properties = materials[material];
        if properties.physical.z == 2.0 {
            let volume = radiance.transmitted * other;
            let luma = dot(volume, vec3f(0.2126,0.7152,0.0722));
            return FilmPixel(vec4f((radiance.total + throughput * s.base) * other, 1.0), vec4f(volume,luma*luma), vec4f(0.0));
        }
        if depth == 0u && params.paint_highlights.w == 9.0 {
            return FilmPixel(vec4f(s.base, 1.0), vec4f(0.0), vec4f(0.0));
        }
        photon_enabled = params.photon_state.y > 0u && properties.photon.x != 0u;
        s.glass_rough = softened_glass(s, properties.transmission.w);
        var current=1.0;if medium_count>0u {current=media[medium_count-1u].w;}else if s.front==0u {current=s.ior;}
        var transmitted_ior=1.0;if s.front==1u {transmitted_ior=s.ior;}else if medium_count>1u {transmitted_ior=media[medium_count-2u].w;}
        eta=transmitted_ior/current;
        let exterior=select(transmitted_ior,current,s.front==1u);
        s.reference.p[18]=vec4f(throughput,exterior);
        if s.transmission>0.0 && (params.atmosphere.y>0.0 || properties.transmission.w>0.0) {
            s.reference.p[1].z=s.glass_rough;
        }
        s.prepared=beaver_openpbr_prepare(s.reference);
        let derived=beaver_openpbr_prepared_properties(s.prepared,s.reference.p[15].w);
        s.absorption=derived.absorption;
        s.scattering=derived.scattering;
        s.scattering_anisotropy=derived.anisotropy;
        s.emission=derived.emission;
        supported_photon_medium = photon_medium_supported(s);
        var emission_weight=1.0;
        if depth>0u && !previous_delta {let t=triangle_at(h.index);let delta=s.position-previous_position;let cosine=abs(dot(s.geometric,-ray.direction));let light_pdf=light_area_pdf(t,previous_position)*dot(delta,delta)/max(cosine,1e-12);emission_weight=mis(previous_pdf,light_pdf);}
        if chain_crossed {emission_weight*=1.0-chain_probability;}
        if caustic_chain {emission_weight=0.0;}
        let emission = throughput * emission_weight * select(s.emission, s.emission * (1.0 - photon_fraction),
            photon_chain && triangle_at(h.index).p1.w > 0.0);
        contribute(&radiance,emission,crossed_glass);
        contribute(&adjustment,emission * (params.paint_weights[1].z - other),crossed_glass);
        if depth==params.tile.w {break;}
        if params.shader_ramp.x > 0.0 && s.transmission == 0.0 {
            let uv = uv_at(triangle_at(h.index), h.bary);
            var paint = properties.paint.xyz;
            if params.shader_style == 9u {
                paint.y *= clamp(sample_map(properties.maps[40], uv).x, 0.0, 1.0);
                paint.z *= clamp(sample_map(properties.maps[41], uv).x, 0.0, 1.0);
            }
            let painted = stylized_surface(s, wo, uv.xy, paint, rng);
            contribute(&radiance, throughput * painted.beauty, crossed_glass);
            contribute(&adjustment, throughput * painted.adjustment, crossed_glass);
            break;
        }
        if photon_enabled && s.front == 1u && s.transmission < 1.0 && s.metal < 1.0 {
            contribute(&radiance, throughput * gather_photons(s, material, wo), crossed_glass);
        }
        origin_weight=shadow_origin_weight(s);
        // Straight-through probability of this surface for translucent shadows.
        // One call site keeps a single inlined copy of the shadow interface;
        // only transmissive and subsurface materials can be translucent.
        if params.reconstruction.w>0.5 {
            if s.transmission>0.0 || properties.subsurface_color.w>0.0 {
                let outward=s.geometric*select(-1.0,1.0,s.front==1u);
                translucency=beaver_openpbr_shadow_interface(s.reference,dot(outward,wo),s.reference.p[15].w).transmission.w;
            }
        }
        hide_refraction=caustic_receiver && translucency>0.0;
        if s.thin==0u {
            if s.front==1u {
                if transmitted_stack.count<8u {transmitted_stack.extinction[transmitted_stack.count]=vec4f(s.absorption+s.scattering,0.0);transmitted_stack.count++;}
            } else if transmitted_stack.count>0u {transmitted_stack.count--;}
        }
        }
        // Shadow rays leave in the medium on their side of the surface. With
        // translucent shadows they pass smooth translucent surfaces.
        let direct_lighting=direct_light(volume_vertex,select(s.position,scatter_position,volume_vertex),s,wo,eta,scatter_g,reflected_stack,transmitted_stack,origin_weight,hide_refraction,rng);
        contribute(&radiance,throughput*direct_lighting.reflected,crossed_glass);
        contribute(&radiance,throughput*direct_lighting.transmitted,true);
        if volume_vertex {
            let u=random(rng);
            let angle=TAU*random(rng);
            let incident=ray.direction;
            ray=Ray(scatter_position,phase_direction(incident,scatter_g,u,angle));
            previous_pdf=henyey_greenstein(scatter_g,dot(incident,ray.direction));
            previous_delta=false;previous_position=scatter_position;
            chain_probability=1.0;chain_crossed=false;
            caustic_receiver=true;caustic_chain=false;
            environment_weight=vec3f(1.0);
            photon_depth = 0u;
            photon_chain = false;
            continue;
        }
        let next=scatter(s,wo,eta,rng);if next.valid==0u || ((dot(next.direction,s.geometric)<0.0)!=(next.transmitted==1u)) {break;}
        let lobe=select(next.glossy,2u,next.transmitted==1u);
        if lobe_depth[lobe]>=params.lobe_depth[lobe] {break;}
        lobe_depth[lobe]++;
        let specular_event=caustic_specular(s,next);
        if !specular_event {
            photon_chain = false;
            photon_depth = select(0u, 1u, photon_enabled && s.front == 1u && next.transmitted == 0u);
            if photon_depth == 1u {
                photon_fraction = clamp(photon_diffuse(s, wo, next.direction) *
                    max(0.0, dot(s.normal, next.direction)) /
                    max(vec3f(1e-20), next.pdf * next.weight), vec3f(0.0), vec3f(1.0));
            }
        } else if photon_depth > 0u && photon_depth < params.photon_state.z &&
            photon_enabled && supported_photon_medium {
            photon_depth++;
            photon_chain = photon_chain || next.transmitted == 1u;
        } else {
            photon_depth = 0u;
            photon_chain = false;
        }
        if params.reconstruction.w>0.5 {
            var through=0.0;
            if next.transmitted==1u {through=translucency;}
            if through>0.0 {chain_probability*=through;chain_crossed=true;} else {chain_probability=origin_weight;chain_crossed=false;}
            // Diffuse transmission through thin translucent shells is not a
            // caustic; it ends the chain like any other rough bounce.
            let refracted=next.transmitted==1u && next.glossy==1u && through>0.0;
            if refracted || specular_event {caustic_chain=caustic_receiver;}
            else {caustic_receiver=origin_weight>=1.0;caustic_chain=false;}
        }
        crossed_glass=crossed_glass || next.transmitted==1u;
        if next.transmitted==1u && s.thin==0u {
            eta_scale*=eta*eta;
            if s.front==1u {if medium_count>=8u {break;}media[medium_count]=vec4f(s.absorption,s.ior);media_scattering[medium_count]=vec4f(s.scattering,s.scattering_anisotropy);medium_count+=1u;}
            else if medium_count>0u {medium_count-=1u;}
        } else if s.front==0u && s.thin==0u && medium_count>0u {
            media[medium_count-1u]=vec4f(s.absorption,s.ior);
            media_scattering[medium_count-1u]=vec4f(s.scattering,s.scattering_anisotropy);
        }
        environment_weight=vec3f(1.0);
        if params.reconstruction.z<0.5 && next.transmitted==0u {
            environment_weight=vec3f(0.0);
            if next.delta==0u {
                let diffuse=environment_diffuse(s,wo,next.direction);
                let scale=max(0.0,dot(s.normal,next.direction))/max(1e-20,next.pdf);
                environment_weight=clamp(diffuse*scale/max(vec3f(1e-20),next.weight),vec3f(0.0),vec3f(1.0));
            }
        }
        throughput*=next.weight;if !all(abs(throughput)<vec3f(1e30)){break;}
        if depth>=3u && params.transport.x>0.0 {let peak=clamp(max(throughput.x,max(throughput.y,throughput.z))*eta_scale,0.0,1.0);let survival=clamp(pow(peak,params.transport.x),0.05,0.95);if random(rng)>survival{break;}throughput/=survival;}
        previous_delta=next.delta==1u;previous_pdf=next.pdf;previous_position=s.position;ray=Ray(s.position+s.geometric*select(-params.transport.w,params.transport.w,next.transmitted==0u),next.direction);
        depth++;
    }
    if !continued {direct=radiance;direct_adjustment=adjustment;}
    let indirect=radiance.total-direct.total;
    let gi_peak=max(indirect.x,max(indirect.y,indirect.z));
    if params.transport.y>0.0 && gi_peak>params.transport.y {
        let gain=params.transport.y/gi_peak;
        radiance.total=direct.total+indirect*gain;
        radiance.transmitted=direct.transmitted+(radiance.transmitted-direct.transmitted)*gain;
        adjustment.total=direct_adjustment.total+(adjustment.total-direct_adjustment.total)*gain;
        adjustment.transmitted=direct_adjustment.transmitted+(adjustment.transmitted-direct_adjustment.transmitted)*gain;
    }
    let peak=max(radiance.total.x,max(radiance.total.y,radiance.total.z));
    if params.transport.z>0.0 && peak>params.transport.z {
        let gain=params.transport.z/peak;
        radiance.total*=gain;
        radiance.transmitted*=gain;
        adjustment.total*=gain;
        adjustment.transmitted*=gain;
    }
    radiance.total = radiance.total * other + adjustment.total;
    radiance.transmitted = radiance.transmitted * other + adjustment.transmitted;
    let transmitted=max(radiance.transmitted,vec3f(0.0));
    let luma=dot(transmitted,vec3f(0.2126,0.7152,0.0722));
    return FilmPixel(vec4f(max(radiance.total,vec3f(0.0)),1.0),vec4f(transmitted,luma*luma),vec4f(0.0));
}
fn ground_shadow(ray: Ray, rng: ptr<function, u32>) -> f32 {
    if params.optics.w == 0.0 || ray.direction.y >= -1e-5 { return 0.0; }
    let distance = (params.optics.z - ray.origin.y) / ray.direction.y;
    if distance <= 0.0 { return 0.0; }
    let origin = ray.origin + ray.direction * distance + vec3f(0.0, 2.0 * params.transport.w, 0.0);
    let directions = array(params.key_direction.xyz, params.fill_direction.xyz, params.rim_direction.xyz);
    let strengths = array(params.light.x, params.light.y, params.rim_direction.w);
    var total = select(0.0, max(0.0, params.light.z) * 0.25, params.scene.w != 0u);
    var blocked = 0.0;
    for (var i = 0u; i < 3u; i++) {
        let wi = studio_direction(directions[i], select(0.0, params.key_direction.w, i == 0u && strengths[i] > 0.0), rng);
        let weight = strengths[i] * max(0.0, wi.y);
        total += weight;
        // Nested: naga evaluates both operands of &&, which would trace every ray.
        if weight > 0.0 {
            if shadow_hit(Ray(origin, wi),true,MISS,rng).index != MISS { blocked += weight; }
        }
    }
    let light = emitter_sample(origin, vec3f(0.0), rng);
    if light.pdf > 0.0 {
        let weight = dot(light.radiance, vec3f(0.2126, 0.7152, 0.0722)) * max(0.0, light.direction.y) / light.pdf;
        total += weight;
        if !light.visible { blocked += weight; }
    }
    return min(0.8, blocked / max(1e-6, total));
}

@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=params.tile.x||id.y>=params.tile.y{return;}
    let destination=params.photon_state.y*2u+(id.z*params.tile.y+id.y)*params.tile.x+id.x;
    let tile_pixels=params.tile.x*params.tile.y;
    let local_index=id.y*params.tile.x+id.x;
    let stats_index=params.dispatch.z+id.z*tile_pixels+local_index;
    let fault_index=params.dispatch.w-tile_pixels+local_index;
    if params.adaptive.z>0.0 {
        if film[params.dispatch.z+local_index].base_moments.w!=0.0 {return;}
    }
    // Nested conditions avoid reading another live sample lane on resident
    // renders: Naga evaluates every operand of && even when paging is disabled.
    if params.sampling.z!=0u {
        if params.sampling.w!=0u {
            if film[fault_index].beauty.x==0.0 {return;}
        }
    }
    let pixel=params.resolution.zw+id.xy;let index=pixel.y*params.resolution.x+pixel.x;
    let sample = params.tile.z + id.z;
    let sample_seed = (sample * 277803737u) ^ (params.sampling.x * 747796405u);
    var seed_pixel = index;
    let ratio = bitcast<f32>(params.sampling.y);
    if ratio > 0.0 {
        let block = pixel / 4u;
        let group = params.resolution.x * params.resolution.y
            + block.y * ((params.resolution.x + 3u) / 4u) + block.x;
        var selector = (group * 2891336453u) ^ sample_seed ^ 0x6a09e667u;
        if random(&selector) < ratio { seed_pixel = group; }
    }
    var rng = seed_pixel ^ sample_seed ^ 0xe7037ed1u;
    // Keep the transport stream after the two former camera draws.
    rng = (rng * 747796405u + 2891336453u) * 747796405u + 2891336453u;
    let jitter = pixel_jitter(index, sample, params.sampling.x);
    let filter_width = params.reconstruction.x;
    let coord = vec2f(pixel) + select(vec2f(0.5) + (jitter - 0.5) * filter_width, jitter, filter_width == 1.0);
    let scale=f32(params.resolution.y)*(params.camera.w/50.0)*1.5;
    let screen=vec2f(coord.x-f32(params.resolution.x)*0.5,-coord.y+f32(params.resolution.y)*0.5)/scale;
    var origin=vec3f(-params.pan.xy,params.camera.z);var direction=unit(vec3f(screen,-1.0));
    if params.pan.z>0.5 {origin=vec3f(screen*params.camera.z-params.pan.xy,params.camera.z);direction=vec3f(0.0,0.0,-1.0);}
    if params.optics.x > 0.0 {
        let angle = TAU * random(&rng);
        let radius = params.optics.x * sqrt(random(&rng));
        let focus = origin + direction * (params.optics.y / max(1e-6, -direction.z));
        origin += vec3f(radius * cos(angle), radius * sin(angle), 0.0);
        direction = unit(focus - origin);
    }
    let initial=Ray(params.camera_target.xyz+unrotate(origin),unrotate(direction));
    var value=FilmPixel();
    // Camera coverage is a primary-intersection property, independent of
    // divergent bounce termination. Reuse this hit inside the integrator.
    let primary_hit=closest_hit(initial,true,false,true,true,MISS,&rng);
    if primary_hit.index==MISS {
        let shadow = ground_shadow(initial, &rng);
        value.beauty.a=shadow;
        if params.background.w>0.5 {
            let alpha=select(1.0,shadow,params.pan.w>0.5);
            value.beauty=vec4f(environment(initial.direction) * (1.0-shadow) * params.paint_weights[1].w,alpha);
        }
    }else if page_fault==0u {value=trace(initial,primary_hit,&rng);}
    if params.sampling.z!=0u {
        film[fault_index].beauty.x=f32(page_fault);
        if page_fault!=0u { return; }
    }
    if params.scene.x!=0u {
        let base=value.beauty.rgb-value.transmission.rgb;
        let signal=vec3f(dot(base,vec3f(0.2126,0.7152,0.0722)),base.r-base.g,base.b-base.g);
        value.base_moments=vec4f(signal*signal,0.0);
    }
    if params.adaptive.z>0.0 {
        let rgba=select(vec4f(0.0),value.beauty,abs(value.beauty)<=vec4f(3.402823466e38));
        let signal=vec2f(dot(rgba.rgb,vec3f(0.2126,0.7152,0.0722)),rgba.a);
        let stats=film[stats_index];
        let count=stats.transmission.x+1.0;
        let delta=signal-stats.beauty.xy;
        let mean=stats.beauty.xy+delta/count;
        film[stats_index].beauty=vec4f(mean,stats.beauty.zw+delta*(signal-mean));
        film[stats_index].transmission.x=count;
    }
    if params.tile.z==0u {
        film[destination]=value;
    }else{
        film[destination].beauty+=value.beauty;
        film[destination].transmission+=value.transmission;
        if params.scene.x!=0u {film[destination].base_moments+=value.base_moments;}
    }
}

// One invocation owns a full-frame-aligned group. Separate dispatches provide
// the global ordering between tracing, convergence and the next sample batch.
@compute @workgroup_size(8,8)
fn converge_groups(@builtin(global_invocation_id) id:vec3u) {
    let group=u32(params.adaptive.z);
    let origin=id.xy*group;
    if origin.x>=params.tile.x || origin.y>=params.tile.y {return;}
    let tile_pixels=params.tile.x*params.tile.y;
    let first=params.dispatch.z+origin.y*params.tile.x+origin.x;
    if film[first].base_moments.w!=0.0 {return;}
    let samples=params.tile.z+params.dispatch.y;
    let gain=exp2(clamp(params.adaptive.w,-16.0,16.0));
    let end=min(origin+vec2u(group),params.tile.xy);
    for(var y=origin.y;y<end.y;y++) {
        for(var x=origin.x;x<end.x;x++) {
            let index=params.dispatch.z+y*params.tile.x+x;
            var count=0.0;
            var mean=vec2f(0.0);
            var deviation=vec2f(0.0);
            for(var lane=0u;lane<params.dispatch.x;lane++) {
                let stats=film[index+lane*tile_pixels];
                let n=stats.transmission.x;
                if n==0.0 {continue;}
                let total=count+n;
                let delta=stats.beauty.xy-mean;
                deviation+=stats.beauty.zw+delta*delta*(count*n/total);
                mean+=delta*(n/total);
                count=total;
            }
            if count<params.adaptive.y {return;}
            if params.adaptive.w!=0.0 && mean.x*gain<0.01 && count<params.adaptive.y*2.0 {return;}
            let error=sqrt(max(deviation,vec2f(0.0))/(count*(count-1.0)));
            let relative=error.x/max(abs(mean.x),0.01/gain);
            // NaNs must not stop sampling.
            if !(relative<=params.adaptive.x && error.y<=params.adaptive.x) {return;}
        }
    }
    for(var y=origin.y;y<end.y;y++) {
        for(var x=origin.x;x<end.x;x++) {
            film[params.dispatch.z+y*params.tile.x+x].base_moments.w=f32(samples);
        }
    }
}

@compute @workgroup_size(8,8)
fn resolve_film(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=params.tile.x || id.y>=params.tile.y {return;}
    let tile_pixels=params.tile.x*params.tile.y;
    let index=id.y*params.tile.x+id.x;
    var total=FilmPixel();
    var count=0.0;
    for(var lane=0u;lane<params.dispatch.x;lane++) {
        let value=film[params.photon_state.y*2u+lane*tile_pixels+index];
        total.beauty+=select(vec4f(0.0),value.beauty,abs(value.beauty)<=vec4f(3.402823466e38));
        total.transmission+=select(vec4f(0.0),value.transmission,abs(value.transmission)<=vec4f(3.402823466e38));
        total.base_moments+=select(vec4f(0.0),value.base_moments,abs(value.base_moments)<=vec4f(3.402823466e38));
        if params.adaptive.z>0.0 {count+=film[params.dispatch.z+lane*tile_pixels+index].transmission.x;}
    }
    if params.adaptive.z>0.0 {
        // Carry actual sample counts in the padding lane; a negative sign tells
        // the publisher that this pixel's group has permanently stopped.
        let stopped=film[params.dispatch.z+index].base_moments.w!=0.0;
        total.base_moments.w=select(count,-count,stopped);
    }
    film[params.dispatch.w+index]=total;
}

// Test-only traversal probe (gpu/native_tests.rs): film record i holds a ray
// (beauty: origin and kind, 0 camera or 1 shadow; transmission: direction and
// the target triangle's bits) and receives its hit distance, triangle bits and
// the last two barycentrics in base_moments.
@compute @workgroup_size(64)
fn probe_hits(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=params.tile.x {return;}
    let record=film[id.x];
    let kind=u32(record.beauty.w);
    var rng=id.x*747796405u+2891336453u;
    let h=closest_hit(Ray(record.beauty.xyz,record.transmission.xyz),kind==0u,kind==1u,true,false,bitcast<u32>(record.transmission.w),&rng);
    film[id.x].base_moments=vec4f(h.distance,bitcast<f32>(h.index),h.bary.y,h.bary.z);
}
