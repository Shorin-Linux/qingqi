#version 450
layout(location=0) flat in vec4 rect; layout(location=1) flat in vec4 uv; layout(location=2) flat in vec4 color;
layout(location=3) flat in vec3 shape; layout(location=4) flat in uint kind;
layout(set=0, binding=0) uniform sampler2D masks; layout(set=0, binding=1) uniform sampler2D pictures;
layout(location=0) out vec4 o;
// Corner::edge in paint.rs says how this works. `shape` is the line's width, how far a corner reaches, and its power.
float edge(vec4 r) {
    vec2 h = r.zw / 2.0, d = abs(gl_FragCoord.xy - r.xy - h) - h + shape.y;
    float most = max(d.x, d.y), least = min(d.x, d.y), p = shape.z;
    if (least <= 0.0) return most - shape.y;
    if (p == 2.0) return length(d) - shape.y;
    float q = least / most, a = pow(q, p - 1.0), sum = 1.0 + q * a, root = pow(sum, 1.0 / p), far = most * root;
    return (far - shape.y) / (1.0 + (root * sqrt(1.0 + a * a) / sum - 1.0) * min(2.0 * far / shape.y, 1.0));
}
void main() {
    if (kind == 4) {
        o = textureLod(pictures, (gl_FragCoord.xy - rect.xy) / rect.zw, 0.0) * color.a;
        return;
    }
    if (kind == 2 || kind == 3) {
        ivec2 at = ivec2(uv.xy + clamp((gl_FragCoord.xy - rect.xy) * uv.zw / rect.zw, vec2(0.0), uv.zw - 1.0));
        o = kind == 2 ? color * texelFetch(masks, at, 0).r : texelFetch(pictures, at, 0) * color.a;
        return;
    }
    // Only how much is left of what's there.
    if (kind == 5) { o = vec4(0.0, 0.0, 0.0, clamp(0.5 - edge(rect), 0.0, 1.0)); return; }
    float k, b = shape.x;
    if (kind == 0) {
        float d = edge(rect);
        k = clamp(0.5 - d, 0.0, 1.0);
        if (b > 0.0) k = min(k, clamp(d + b + 0.5, 0.0, 1.0));
    } else k = smoothstep(0.0, 1.0, 0.5 - edge(vec4(rect.xy + b, rect.zw - 2.0 * b)) / b * 0.5);
    o = color * k;
}
