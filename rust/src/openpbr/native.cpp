#define GLM_FORCE_SWIZZLE
#include <glm/glm.hpp>
// The reference asserts on numerical edge cases that its BSDF otherwise tolerates,
// such as a blended fuzz normal at a grazing view. Release builds do not define
// NDEBUG for this C++ unit, so leaving <cassert> active would abort the whole app
// during CPU rendering. Define BEAVER_OPENPBR_ASSERTIONS to re-enable them.
#ifndef BEAVER_OPENPBR_ASSERTIONS
#define OPENPBR_ASSERT(expr, message) ((void)0)
#define OPENPBR_ASSERT_UNREACHABLE(message) ((void)0)
#endif
#include "bridge.h"
#include <cstring>
#include <type_traits>

static BeaverOpenPbrInputs unpack(const float* values) {
    BeaverOpenPbrInputs a;
    for (int i = 0; i < 21; ++i) a.p[i] = vec4(values[4*i], values[4*i+1], values[4*i+2], values[4*i+3]);
    return a;
}
static const OpenPBR_PreparedBsdf& prepare_cached(const float* values) {
    struct Cache { float key[84]; OpenPBR_PreparedBsdf prepared; bool valid = false; };
    static thread_local Cache cache;
    float key[84]; std::memcpy(key,values,sizeof(key));
    key[79]=0.0f; // Diffuse/specular AOV selection does not change preparation.
    if (!cache.valid || std::memcmp(cache.key,key,sizeof(key))!=0) {
        cache.prepared=beaver_openpbr_prepare(unpack(key));
        std::memcpy(cache.key,key,sizeof(key));cache.valid=true;
    }
    return cache.prepared;
}
extern "C" void beaver_openpbr_native_eval(const float* values, const float* direction, float* result) {
    const vec4 v = beaver_openpbr_prepared_evaluate(prepare_cached(values), vec3(direction[0], direction[1], direction[2]), values[79]);
    for (int i = 0; i < 4; ++i) result[i] = v[i];
}
extern "C" void beaver_openpbr_native_sample(const float* values, const float* randoms, float* result, unsigned int* flags) {
    const BeaverOpenPbrSample s = beaver_openpbr_prepared_sample(prepare_cached(values), vec3(randoms[0], randoms[1], randoms[2]), values[79]);
    for (int i = 0; i < 3; ++i) { result[i] = s.direction[i]; result[i+3] = s.weight[i]; }
    result[6] = s.pdf; *flags = s.flags;
}
extern "C" void beaver_openpbr_native_properties(const float* values, float* result) {
    const BeaverOpenPbrProperties p = beaver_openpbr_prepared_properties(prepare_cached(values), values[63]);
    for (int i = 0; i < 3; ++i) { result[i] = p.absorption[i]; result[i+3] = p.scattering[i]; result[i+7] = p.emission[i]; }
    result[6] = p.anisotropy;
}
extern "C" void beaver_openpbr_native_translucent_shadow(const float* values, float cos_theta, float* result) {
    const vec4 v = beaver_openpbr_shadow_interface(unpack(values), cos_theta, values[63]).transmission;
    for (int i = 0; i < 4; ++i) result[i] = v[i];
}
