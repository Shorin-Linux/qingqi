#version 450
layout(push_constant) uniform P { vec2 size; } p;
layout(location=0) in vec4 rect; layout(location=1) in vec4 clip; layout(location=2) in vec4 uv;
layout(location=3) in vec4 color; layout(location=4) in vec2 shape; layout(location=5) in uint kind;
layout(location=0) flat out vec4 o_rect; layout(location=1) flat out vec4 o_uv; layout(location=2) flat out vec4 o_color;
layout(location=3) flat out vec2 o_shape; layout(location=4) flat out uint o_kind;
void main() {
    vec2 a = max(floor(rect.xy), clip.xy), b = min(ceil(rect.xy + rect.zw), clip.zw);
    vec2 at = mix(a, max(a, b), vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1));
    o_rect = rect; o_uv = uv; o_color = vec4(color.rgb * color.a, color.a); o_shape = shape; o_kind = kind;
    gl_Position = vec4(at / p.size * 2.0 - 1.0, 0.0, 1.0);
}
