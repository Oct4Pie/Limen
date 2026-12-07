#version 450
layout(quads, fractional_odd_spacing, cw) in;
layout(location = 0) in vec4 ccolor[];
layout(location = 1) patch in vec4 tint;
layout(location = 0) out vec4 ecolor;
void main() {
   vec2 t = gl_TessCoord.xy;
   vec4 a = mix(gl_in[0].gl_Position, gl_in[1].gl_Position, t.x);
   vec4 b = mix(gl_in[3].gl_Position, gl_in[2].gl_Position, t.x);
   vec4 p = mix(a, b, t.y);
   p.y += 0.05 * sin(t.x * 11.0);
   gl_Position = p;
   vec4 c = mix(mix(ccolor[0], ccolor[1], t.x), mix(ccolor[3], ccolor[2], t.x), t.y);
   ecolor = vec4(c.rgb * 0.7 + vec3(t, 0.0) * 0.3 + tint.rgb, 1.0);
}
