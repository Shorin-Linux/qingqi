#version 450
layout(push_constant) uniform P { vec2 size; float smoothing; } p;
layout(location=0) in vec4 rect; layout(location=1) in vec4 clip; layout(location=2) in vec4 uv;
layout(location=3) in vec4 color; layout(location=4) in vec2 shape; layout(location=5) in uint kind;
layout(location=0) flat out vec4 o_rect; layout(location=1) flat out vec4 o_uv; layout(location=2) flat out vec4 o_color;
layout(location=3) flat out vec3 o_shape; layout(location=4) flat out uint o_kind;
void main() {
    vec2 a = max(floor(rect.xy), clip.xy), b = min(ceil(rect.xy + rect.zw), clip.zw);
    vec2 at = mix(a, max(a, b), vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1));
    // Corner::new in paint.rs.
    float half_ = max(min(rect.z, rect.w) / 2.0 - (kind == 1 ? shape.y : 0.0), 0.0), r = min(shape.x, half_);
    float more = r > 0.0 ? min(p.smoothing, half_ / r - 1.0) : 0.0;
    o_shape = vec3(shape.y, r * (1.0 + more), more > 0.0 ? -log(2.0) / log(1.0 - (1.0 - sqrt(0.5)) / (1.0 + more)) : 2.0);
    o_rect = rect; o_uv = uv; o_color = vec4(color.rgb * color.a, color.a); o_kind = kind;
    gl_Position = vec4(at / p.size * 2.0 - 1.0, 0.0, 1.0);
}
