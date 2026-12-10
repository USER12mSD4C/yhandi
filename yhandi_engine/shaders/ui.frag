#version 450

layout(location = 0) in vec2 in_uv;
layout(location = 1) in flat uint out_prim_id;

layout(location = 0) out vec4 out_color;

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

layout(std430, binding = 0) readonly buffer PrimitiveBuffer {
    UiPrimitive primitives[];
};

layout(binding = 1) uniform sampler2D font_texture;
layout(binding = 2) uniform sampler2D image_texture;

float sdRoundBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    UiPrimitive prim = primitives[out_prim_id];

    if (prim.primitive_type == 1) {
        vec2 glyph_uv = prim.uv_rect.xy + in_uv * (prim.uv_rect.zw - prim.uv_rect.xy);
        float alpha = texture(font_texture, glyph_uv).r;

        out_color = vec4(prim.color.rgb, prim.color.a * alpha);

        if (out_color.a < 0.01) {
            discard;
        }
    }
    else if (prim.primitive_type == 2) {
        vec2 image_uv = prim.uv_rect.xy + in_uv * (prim.uv_rect.zw - prim.uv_rect.xy);
        vec4 tex = texture(image_texture, image_uv);
        if (prim.border_radius > 0.0) {
            vec2 size = prim.rect.zw;
            vec2 p = (in_uv - 0.5) * size;
            float r = min(prim.border_radius, min(size.x, size.y) * 0.5);
            float d = sdRoundBox(p, size * 0.5, r);
            float aa = fwidth(d);
            tex.a *= 1.0 - smoothstep(-aa, aa, d);
        }
        out_color = tex * prim.color;
        if (out_color.a < 0.01) {
            discard;
        }
    }
    else {
        vec2 size = prim.rect.zw;
        vec2 p = (in_uv - 0.5) * size;
        vec2 half_size = size * 0.5;

        float r = min(prim.border_radius, min(half_size.x, half_size.y));
        float d = sdRoundBox(p, half_size, r);

        vec4 final_color = vec4(0.0);

        if (prim.shadow_blur > 0.0) {
            vec2 shadow_p = p - prim.shadow_offset;
            float shadow_d = sdRoundBox(shadow_p, half_size, r);
            float blur = max(prim.shadow_blur, fwidth(shadow_d));
            float shadow_alpha = 1.0 - smoothstep(-blur, blur, shadow_d);
            final_color = vec4(0.0, 0.0, 0.0, 0.5 * shadow_alpha);
        }

        float aa = fwidth(d);
        float shape_alpha = 1.0 - smoothstep(-aa, aa, d);
        vec4 shape_color = prim.color;

        if (prim.border_thickness > 0.0) {
            float border_d = abs(d + prim.border_thickness * 0.5) - prim.border_thickness * 0.5;
            float border_aa = fwidth(border_d);
            float border_alpha = 1.0 - smoothstep(-border_aa, border_aa, border_d);
            shape_color = mix(shape_color, prim.border_color, border_alpha);
        }

        final_color = mix(final_color, shape_color, shape_alpha);

        if (final_color.a < 0.005) {
            discard;
        }

        out_color = final_color;
    }
}
