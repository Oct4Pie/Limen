#version 450
layout(triangles, equal_spacing, ccw) in;
layout(location = 0) in vec4 ccolor[];
layout(location = 0) out vec4 ecolor;
void main() {
   vec3 t = gl_TessCoord;
   vec4 p = t.x * gl_in[0].gl_Position + t.y * gl_in[1].gl_Position + t.z * gl_in[2].gl_Position;
   p.xy += 0.04 * sin(t.xy * 13.0);
   gl_Position = p;
   vec4 c = t.x * ccolor[0] + t.y * ccolor[1] + t.z * ccolor[2];
   ecolor = vec4(mix(c.rgb, t, 0.5), 1.0);
}
