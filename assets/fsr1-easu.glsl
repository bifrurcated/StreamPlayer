// GLSL port of the FP32 EASU pass in AMD FidelityFX Super Resolution 1.
// https://github.com/GPUOpen-Effects/FidelityFX-FSR/blob/master/ffx-fsr/ffx_fsr1.h
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

float fsrLuma(vec3 color) {
    return color.g + 0.5 * (color.r + color.b);
}

void easuGradient(inout vec2 direction, inout float edge, float weight,
                  float up, float left, float center, float right, float down) {
    vec2 gradient = vec2(right - left, down - up);
    vec2 span = max(abs(vec2(right, down) - center), abs(center - vec2(left, up)));
    vec2 strength = min(abs(gradient) / max(span, vec2(1e-6)), vec2(1.0));
    direction += gradient * weight;
    edge += dot(strength, strength) * weight;
}

void easuTap(inout vec3 sum, inout float total, vec2 offset, vec3 color,
             vec2 direction, vec2 stretch, float lobe) {
    vec2 axis = vec2(dot(offset, direction), dot(offset, vec2(-direction.y, direction.x)));
    axis *= stretch;
    float distanceSquared = min(dot(axis, axis), 1.0 / lobe);
    float base = 0.4 * distanceSquared - 1.0;
    float window = lobe * distanceSquared - 1.0;
    float weight = (25.0 / 16.0 * base * base - 9.0 / 16.0) * window * window;
    sum += color * weight;
    total += weight;
}

vec3 easuSample(vec2 base, vec2 offset) {
    return HOOKED_tex((base + offset + 0.5) * HOOKED_pt).rgb;
}

vec4 hook() {
    vec2 source = HOOKED_pos * HOOKED_size - 0.5;
    vec2 base = floor(source);
    vec2 fraction = fract(source);

    //   b c
    // e f g h
    // i j k l
    //   n o
    vec3 b = easuSample(base, vec2( 0, -1));
    vec3 c = easuSample(base, vec2( 1, -1));
    vec3 e = easuSample(base, vec2(-1,  0));
    vec3 f = easuSample(base, vec2( 0,  0));
    vec3 g = easuSample(base, vec2( 1,  0));
    vec3 h = easuSample(base, vec2( 2,  0));
    vec3 i = easuSample(base, vec2(-1,  1));
    vec3 j = easuSample(base, vec2( 0,  1));
    vec3 k = easuSample(base, vec2( 1,  1));
    vec3 l = easuSample(base, vec2( 2,  1));
    vec3 n = easuSample(base, vec2( 0,  2));
    vec3 o = easuSample(base, vec2( 1,  2));

    float fl = fsrLuma(f), gl = fsrLuma(g), jl = fsrLuma(j), kl = fsrLuma(k);
    vec2 direction = vec2(0.0);
    float edge = 0.0;
    vec2 inverse = 1.0 - fraction;
    easuGradient(direction, edge, inverse.x * inverse.y, fsrLuma(b), fsrLuma(e), fl, gl, jl);
    easuGradient(direction, edge, fraction.x * inverse.y, fsrLuma(c), fl, gl, fsrLuma(h), kl);
    easuGradient(direction, edge, inverse.x * fraction.y, fl, fsrLuma(i), jl, kl, fsrLuma(n));
    easuGradient(direction, edge, fraction.x * fraction.y, gl, jl, kl, fsrLuma(l), fsrLuma(o));

    float magnitude = dot(direction, direction);
    direction = magnitude < 1.0 / 32768.0 ? vec2(1.0, 0.0) : direction * inversesqrt(magnitude);
    edge = 0.25 * edge * edge;
    float diagonal = 1.0 / max(abs(direction.x), abs(direction.y));
    vec2 stretch = mix(vec2(1.0), vec2(diagonal, 0.5), edge);
    float lobe = mix(0.5, 0.21, edge);

    vec3 sum = vec3(0.0);
    float total = 0.0;
    easuTap(sum, total, vec2( 0, -1) - fraction, b, direction, stretch, lobe);
    easuTap(sum, total, vec2( 1, -1) - fraction, c, direction, stretch, lobe);
    easuTap(sum, total, vec2(-1,  0) - fraction, e, direction, stretch, lobe);
    easuTap(sum, total, vec2( 0,  0) - fraction, f, direction, stretch, lobe);
    easuTap(sum, total, vec2( 1,  0) - fraction, g, direction, stretch, lobe);
    easuTap(sum, total, vec2( 2,  0) - fraction, h, direction, stretch, lobe);
    easuTap(sum, total, vec2(-1,  1) - fraction, i, direction, stretch, lobe);
    easuTap(sum, total, vec2( 0,  1) - fraction, j, direction, stretch, lobe);
    easuTap(sum, total, vec2( 1,  1) - fraction, k, direction, stretch, lobe);
    easuTap(sum, total, vec2( 2,  1) - fraction, l, direction, stretch, lobe);
    easuTap(sum, total, vec2( 0,  2) - fraction, n, direction, stretch, lobe);
    easuTap(sum, total, vec2( 1,  2) - fraction, o, direction, stretch, lobe);

    vec3 low = min(min(f, g), min(j, k));
    vec3 high = max(max(f, g), max(j, k));
    return vec4(clamp(sum / total, low, high), HOOKED_tex(HOOKED_pos).a);
}
