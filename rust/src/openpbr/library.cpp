// Preprocessed as GLSL, even when the build host compiler is C++.
#define OPENPBR_LANGUAGE_TARGET_GLSL 1
// Assertions have no GPU behavior. Empty statements avoid emitting thousands
// of do/while(false) loops through the GLSL -> WGSL -> driver compiler chain.
#define OPENPBR_ASSERT(expr, message)
#define OPENPBR_ASSERT_UNREACHABLE(message)
#include "bridge.h"
