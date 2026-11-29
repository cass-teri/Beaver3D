// Hardware traversal for GPUs with ray queries. build.rs substitutes this for
// the software traversal in trace.wgsl to make the *_rt pipelines.
//
// The acceleration structure has up to two geometries over the packed
// triangles (PackedScene::new with hardware traversal): first the triangles
// whose material stops every ray (SOLID_FOR_ALPHA_SHADOWS), marked opaque so
// the traversal hardware commits them itself, then from triangle
// params.scene.y the rest, which are offered here as candidates and accepted
// by the same accept_hit rules as the software BVH. Their geometry asks for no
// duplicate candidates, so stochastic presence and opacity draw once per triangle.
@group(0) @binding(9) var scene_tlas:acceleration_structure;
fn closest_hit(ray:Ray,primary:bool,shadow:bool,plates:bool,presence:bool,target_index:u32,rng:ptr<function,u32>)->Hit {
    var query:ray_query;
    rayQueryInitialize(&query,scene_tlas,RayDesc(0u,0xffu,0.00001,1e30,ray.origin,ray.direction));
    while rayQueryProceed(&query) {
        let candidate=rayQueryGetCandidateIntersection(&query);
        if candidate.kind==RAY_QUERY_INTERSECTION_TRIANGLE {
            let index=params.scene.y+candidate.primitive_index;
            let b=candidate.barycentrics;
            let h=Hit(candidate.t,index,vec3f(1.0-b.x-b.y,b.x,b.y));
            if accept_hit(triangle_at(index),index,h,primary,shadow,plates,presence,target_index,rng) {
                rayQueryConfirmIntersection(&query);
            }
        }
    }
    let committed=rayQueryGetCommittedIntersection(&query);
    if committed.kind==RAY_QUERY_INTERSECTION_NONE {return Hit(1e30,MISS,vec3f(0.0));}
    // With no opaque triangles the candidate geometry is geometry 0 and starts at 0.
    let index=committed.primitive_index+select(0u,params.scene.y,committed.geometry_index!=0u);
    let b=committed.barycentrics;
    return Hit(committed.t,index,vec3f(1.0-b.x-b.y,b.x,b.y));
}
