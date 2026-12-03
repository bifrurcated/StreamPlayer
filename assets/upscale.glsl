vec4 hook() {
    vec4 center = HOOKED_tex(HOOKED_pos);
    vec3 left = HOOKED_texOff(vec2(-1.0, 0.0)).rgb;
    vec3 right = HOOKED_texOff(vec2(1.0, 0.0)).rgb;
    vec3 up = HOOKED_texOff(vec2(0.0, -1.0)).rgb;
    vec3 down = HOOKED_texOff(vec2(0.0, 1.0)).rgb;
    vec3 average = (left + right + up + down) * 0.25;
    vec3 lower = min(center.rgb, min(min(left, right), min(up, down)));
    vec3 upper = max(center.rgb, max(max(left, right), max(up, down)));
    return vec4(clamp(center.rgb + 0.2 * (center.rgb - average), lower, upper), center.a);
}
