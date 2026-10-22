#version 450
layout(set=0, binding=0) uniform sampler2D images[2];
layout(location=0) out vec4 color;
void main()
{
    vec2 uv = gl_FragCoord.xy * 0.125;
    vec4 values[24];
    values[0] = textureLod(images[0], uv, 0.0);
    values[1] = textureLod(images[0], uv, 0.5);
    values[2] = texture(images[0], uv);
    values[3] = texelFetch(images[0], ivec2(0), 0);
    values[4] = texelFetch(images[0], ivec2(0), 1);
    values[5] = textureGather(images[0], uv, 0);
    values[6] = vec4(textureQueryLod(images[0], uv), 0.0, 1.0);
    values[7] = vec4(textureSize(images[0], 0), textureQueryLevels(images[0]), 1.0);
    values[8] = texelFetch(images[0], ivec2(0), -1);
    values[9] = texelFetch(images[0], ivec2(0), 1234567);
    values[10] = texelFetch(images[0], ivec2(0), 3);
    values[11] = texelFetch(images[0], ivec2(1234567), 0);
    values[12] = textureLod(images[1], uv, 0.0);
    values[13] = textureLod(images[1], uv, 0.5);
    values[14] = texture(images[1], uv);
    values[15] = texelFetch(images[1], ivec2(0), 0);
    values[16] = texelFetch(images[1], ivec2(0), 1);
    values[17] = textureGather(images[1], uv, 0);
    values[18] = vec4(textureQueryLod(images[1], uv), 0.0, 1.0);
    values[19] = vec4(textureSize(images[1], 0), textureQueryLevels(images[1]), 1.0);
    values[20] = texelFetch(images[1], ivec2(0), -1);
    values[21] = texelFetch(images[1], ivec2(0), 1234567);
    values[22] = texelFetch(images[1], ivec2(0), 3);
    values[23] = texelFetch(images[1], ivec2(1234567), 0);
    color = values[int(gl_FragCoord.x) + 12 * int(gl_FragCoord.y)];
}
