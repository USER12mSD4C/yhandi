#version 330 core
layout(location = 0) in vec2 in_position;

layout(std140) uniform Uniforms {
    vec2 screen_size;
};

struct UiPrimitive {
    vec4 rect;
    vec4 uv_rect;
    vec4 color;
    vec4 border_color;
    float border_radius;
    float border_thickness;
    float shadow_blur;
    float _pad0;
    vec2 shadow_offset;
    uint primitive_type;
    int texture_index;
};

layout(std140) uniform PrimitiveBlock {
    UiPrimitive primitives[16000];
};

out vec2 out_uv;
flat out uint out_prim_id;

void main() {
    uint prim_id = uint(gl_InstanceID);
    UiPrimitive prim = primitives[prim_id];
    
    vec2 pos = prim.rect.xy;
    vec2 size = prim.rect.zw;
    
    vec2 vertices[4] = vec2[](
        vec2(0.0, 0.0),
        vec2(1.0, 0.0),
        vec2(0.0, 1.0),
        vec2(1.0, 1.0)
    );
    
    vec2 in_pos = vertices[gl_VertexID];
    out_uv = in_pos;
    
    vec2 pixel_pos = pos + in_pos * size;
    vec2 ndc_pos = (pixel_pos / screen_size) * 2.0 - 1.0;
    gl_Position = vec4(ndc_pos, 0.0, 1.0);
    out_prim_id = prim_id;
}
