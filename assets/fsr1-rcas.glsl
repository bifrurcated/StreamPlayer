// GLSL port of the FP32 RCAS pass in AMD FidelityFX Super Resolution 1.
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Distributed under the MIT license included in fsr1-easu.glsl.

vec4 hook() {
    vec4 center = FSR1_EASU_tex(FSR1_EASU_pos);
    vec3 up = FSR1_EASU_texOff(vec2(0, -1)).rgb;
    vec3 left = FSR1_EASU_texOff(vec2(-1, 0)).rgb;
    vec3 right = FSR1_EASU_texOff(vec2(1, 0)).rgb;
    vec3 down = FSR1_EASU_texOff(vec2(0, 1)).rgb;

    // Limit the negative lobe to avoid clipping highlights and shadows.
    vec3 low = min(min(up, left), min(right, down));
    vec3 high = max(max(up, left), max(right, down));
    vec3 hitLow = min(low, center.rgb) / max(4.0 * high, vec3(1e-6));
    vec3 hitHigh = (max(high, center.rgb) - 1.0) / max(4.0 * (1.0 - low), vec3(1e-6));
    vec3 limit = max(-hitLow, hitHigh);
    // One stop of sharpness reduction for compressed video.
    float lobe = 0.5 * clamp(max(max(limit.r, limit.g), limit.b), -0.1875, 0.0);
    vec3 color = (center.rgb + lobe * (up + left + right + down)) / (1.0 + 4.0 * lobe);
    return vec4(color, center.a);
}
