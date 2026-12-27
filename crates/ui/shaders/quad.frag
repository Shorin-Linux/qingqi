#version 450
layout(location=0) flat in vec4 rect; layout(location=1) flat in vec4 uv; layout(location=2) flat in vec4 color;
layout(location=3) flat in vec2 shape; layout(location=4) flat in uint kind;
layout(set=0, binding=0) uniform sampler2D masks; layout(set=0, binding=1) uniform sampler2D pictures;
layout(location=0) out vec4 o;
float edge(vec4 r, float k) { vec2 h = r.zw / 2.0, d = abs(gl_FragCoord.xy - r.xy - h) - h + k; return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - k; }
void main() {
    if (kind == 4) {
        o = textureLod(pictures, (gl_FragCoord.xy - rect.xy) / rect.zw, 0.0) * color.a;
        return;
    }
    if (kind >= 2) {
        ivec2 at = ivec2(uv.xy + clamp((gl_FragCoord.xy - rect.xy) * uv.zw / rect.zw, vec2(0.0), uv.zw - 1.0));
        o = kind == 2 ? color * texelFetch(masks, at, 0).r : texelFetch(pictures, at, 0) * color.a;
        return;
    }
    float k;
    if (kind == 0) {
        float d = edge(rect, min(shape.x, min(rect.z, rect.w) / 2.0));
        k = clamp(0.5 - d, 0.0, 1.0);
        if (shape.y > 0.0) k = min(k, clamp(d + shape.y + 0.5, 0.0, 1.0));
    } else { float b = shape.y; k = smoothstep(0.0, 1.0, 0.5 - edge(vec4(rect.xy + b, rect.zw - 2.0 * b), shape.x) / b * 0.5); }
    o = color * k;
}
