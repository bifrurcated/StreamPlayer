float luminance(vec3 rgb) {
    return dot(rgb, vec3(0.2126, 0.7152, 0.0722));
}

vec3 smooth_boundary(vec3 center, vec2 pos, vec2 step_dir) {
    vec3 across = HOOKED_tex(pos + step_dir).rgb;
    vec3 inside = HOOKED_tex(pos - step_dir).rgb;
    vec3 beyond = HOOKED_tex(pos + 2.0 * step_dir).rgb;
    float seam = abs(luminance(across) - luminance(center));
    float texture_detail = abs(luminance(inside) - luminance(center))
                         + abs(luminance(beyond) - luminance(across));
    float keep_edge = smoothstep(0.045, 0.16, seam);
    float keep_texture = smoothstep(0.025, 0.10, texture_detail);
    return (across - center) * (0.42 * DEBLOCK_STRENGTH) * (1.0 - keep_edge) * (1.0 - keep_texture);
}

vec4 hook() {
    vec4 center = HOOKED_tex(HOOKED_pos);
    vec2 pixel = floor(HOOKED_pos * DEBLOCK_SOURCE_SIZE);
    vec2 inv_size = 1.0 / DEBLOCK_SOURCE_SIZE;
    vec2 cell = mod(pixel, 8.0);
    vec3 correction = vec3(0.0);
    if (cell.x == 0.0 && pixel.x >= 2.0)
        correction += smooth_boundary(center.rgb, HOOKED_pos, vec2(-inv_size.x, 0.0));
    else if (cell.x == 7.0 && pixel.x + 2.0 < DEBLOCK_SOURCE_SIZE.x)
        correction += smooth_boundary(center.rgb, HOOKED_pos, vec2(inv_size.x, 0.0));
    if (cell.y == 0.0 && pixel.y >= 2.0)
        correction += smooth_boundary(center.rgb, HOOKED_pos, vec2(0.0, -inv_size.y));
    else if (cell.y == 7.0 && pixel.y + 2.0 < DEBLOCK_SOURCE_SIZE.y)
        correction += smooth_boundary(center.rgb, HOOKED_pos, vec2(0.0, inv_size.y));
    return vec4(center.rgb + correction, center.a);
}
