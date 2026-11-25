// Beaver3D integration of Adobe OpenPBR. The BSDF itself is unmodified upstream code.
// This header is compiled for C++ and translated from GLSL to WGSL at build time.
#include "openpbr.h"

struct BeaverOpenPbrInputs { vec4 p[21]; };
struct BeaverOpenPbrSample { vec3 direction; vec3 weight; float pdf; OPENPBR_UINT32 flags; };
struct BeaverOpenPbrProperties { vec3 absorption; vec3 scattering; float anisotropy; vec3 emission; };

// OpenPBR defines albedo-like colours, weights, roughnesses and anisotropies on
// [0, 1] and the reference BSDF assumes those ranges. Authored graphs can exceed
// them (for example the Playground's "colorcorrect gain=4" subsurface colours),
// which would otherwise make surfaces reflect more light than they receive.
// Emission colour stays unbounded because finite USD lights encode radiance there.
float beaver_unit(float v) { return clamp(v, 0.0f, 1.0f); }
vec3 beaver_unit3(vec3 v) { return clamp(v, vec3(0.0f), vec3(1.0f)); }

OpenPBR_ResolvedInputs beaver_openpbr_inputs(BeaverOpenPbrInputs a)
{
    OpenPBR_ResolvedInputs r = openpbr_make_default_resolved_inputs();
    r.base_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[0], xyz)); r.base_weight = beaver_unit(a.p[0].w);
    r.base_metalness = beaver_unit(a.p[1].x); r.base_diffuse_roughness = beaver_unit(a.p[1].y);
    r.specular_roughness = beaver_unit(a.p[1].z); r.specular_roughness_anisotropy = beaver_unit(a.p[1].w);
    r.specular_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[2], xyz)); r.specular_weight = max(a.p[2].w, 0.0f);
    r.specular_ior = a.p[3].x; r.transmission_weight = beaver_unit(a.p[3].y);
    r.geometry_thin_walled = a.p[3].z > 0.5f; r.geometry_opacity = beaver_unit(a.p[3].w);
    r.transmission_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[4], xyz)); r.transmission_depth = max(a.p[4].w, 0.0f);
    r.transmission_scatter = beaver_unit3(OPENPBR_SWIZZLE(a.p[5], xyz)); r.transmission_scatter_anisotropy = clamp(a.p[5].w, -1.0f, 1.0f);
    r.subsurface_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[6], xyz)); r.subsurface_weight = beaver_unit(a.p[6].w);
    r.subsurface_radius_scale = beaver_unit3(OPENPBR_SWIZZLE(a.p[7], xyz)); r.subsurface_radius = max(a.p[7].w, 0.0f);
    r.subsurface_scatter_anisotropy = clamp(a.p[8].x, -1.0f, 1.0f);
    r.transmission_dispersion_scale = beaver_unit(a.p[8].y); r.transmission_dispersion_abbe_number = a.p[8].z;
    r.coat_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[9], xyz)); r.coat_weight = beaver_unit(a.p[9].w);
    r.coat_roughness = beaver_unit(a.p[10].x); r.coat_roughness_anisotropy = beaver_unit(a.p[10].y);
    r.coat_ior = a.p[10].z; r.coat_darkening = beaver_unit(a.p[10].w);
    r.fuzz_color = beaver_unit3(OPENPBR_SWIZZLE(a.p[11], xyz)); r.fuzz_weight = beaver_unit(a.p[11].w);
    r.fuzz_roughness = beaver_unit(a.p[12].x); r.thin_film_weight = beaver_unit(a.p[12].y);
    r.thin_film_thickness = max(a.p[12].z, 0.0f); r.thin_film_ior = a.p[12].w;
    r.emission_color = max(OPENPBR_SWIZZLE(a.p[13], xyz), vec3(0.0f)); r.emission_luminance = max(a.p[13].w, 0.0f);
    r.geometry_basis = openpbr_make_basis(OPENPBR_SWIZZLE(a.p[14], xyz), OPENPBR_SWIZZLE(a.p[15], xyz), a.p[14].w);
    r.geometry_coat_basis = openpbr_make_basis(OPENPBR_SWIZZLE(a.p[16], xyz), OPENPBR_SWIZZLE(a.p[17], xyz), a.p[16].w);
    return r;
}

OpenPBR_PreparedBsdf beaver_openpbr_prepare(BeaverOpenPbrInputs a)
{
    return openpbr_prepare(beaver_openpbr_inputs(a), OPENPBR_SWIZZLE(a.p[18], xyz), OPENPBR_SWIZZLE(a.p[20], xyz), a.p[18].w, OPENPBR_SWIZZLE(a.p[19], xyz));
}

vec4 beaver_openpbr_prepared_evaluate(OpenPBR_PreparedBsdf p, vec3 direction, float component)
{
    OpenPBR_DiffuseSpecular v = openpbr_eval(p, direction);
    vec3 value = v.specular + v.diffuse;
    if (component == 1.0f) value = v.specular;
    if (component == 2.0f) value = v.diffuse;
    return vec4(value, openpbr_pdf(p, direction));
}

BeaverOpenPbrSample beaver_openpbr_prepared_sample(OpenPBR_PreparedBsdf p, vec3 randoms, float component)
{
    BeaverOpenPbrSample result;
    OpenPBR_DiffuseSpecular weight;
    openpbr_sample(p, randoms, result.direction, weight, result.pdf, result.flags);
    if (result.pdf <= 0.0f) {
        result.direction = vec3(0.0f); result.weight = vec3(0.0f); result.flags = 0;
        return result;
    }
    result.weight = weight.diffuse + weight.specular;
    if (component == 1.0f) result.weight = weight.specular;
    if (component == 2.0f) result.weight = weight.diffuse;
    return result;
}

BeaverOpenPbrProperties beaver_openpbr_prepared_properties(OpenPBR_PreparedBsdf p, float centimeters_per_unit)
{
    BeaverOpenPbrProperties result;
    // Reference volume coefficients are inverse centimeters; geometry uses normalized meters.
    result.absorption = openpbr_calculate_absorption_coefficient(p.volume) * centimeters_per_unit;
    result.scattering = openpbr_calculate_scattering_coefficient(p.volume) * centimeters_per_unit;
    result.anisotropy = p.volume.anisotropy;
    result.emission = p.emission;
    return result;
}

// Adobe's biased straight-through shadow transmission for translucent materials
// (openpbr_translucent_shadow_weight_and_prob), and the extinction of the
// interior volume a shadow ray enters, in inverse normalized scene units.
// cos_theta is the cosine between the outward geometric normal and the
// direction back to the shadow-ray origin; it is positive on the front side.
// transmission.xyz is the colour weight and transmission.w the probability.
struct BeaverOpenPbrShadow { vec4 transmission; vec3 extinction; };

BeaverOpenPbrShadow beaver_openpbr_shadow_interface(BeaverOpenPbrInputs a, float cos_theta, float centimeters_per_unit)
{
    OpenPBR_ResolvedInputs r = beaver_openpbr_inputs(a);
    OpenPBR_VolumeDerivedProps props;
    OpenPBR_PreparedBsdf prepared;
    openpbr_prepare_volume(r, props, prepared, true);
    BeaverOpenPbrShadow result;
    result.transmission = openpbr_translucent_shadow_weight_and_prob(r, props, cos_theta);
    result.extinction = (openpbr_calculate_absorption_coefficient(prepared.volume)
        + openpbr_calculate_scattering_coefficient(prepared.volume)) * centimeters_per_unit;
    return result;
}
